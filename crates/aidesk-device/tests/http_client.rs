use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use aidesk_device::DeviceIdentity;
use aidesk_device::{
    AuthClient, ClientConfig, DeviceService, Error, MemorySessionStore, Session, SessionStore,
    StorageError,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::Query,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
};
use serde_json::json;
use tokio::{sync::oneshot, task::JoinHandle};

struct Server {
    url: String,
    shutdown: Option<oneshot::Sender<()>>,
    task: JoinHandle<std::io::Result<()>>,
}

impl Server {
    async fn start(app: Router) -> Result<Self> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let (tx, rx) = oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await
        });
        Ok(Self {
            url,
            shutdown: Some(tx),
            task,
        })
    }

    fn client(&self) -> Result<AuthClient> {
        let mut config = ClientConfig::new(&self.url);
        config.use_proxy_env = false;
        Ok(AuthClient::new(config)?)
    }

    async fn stop(&mut self) -> Result<()> {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        tokio::time::timeout(Duration::from_secs(5), &mut self.task).await???;
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn user() -> serde_json::Value {
    json!({"id":"1","username":"alice","role":"user","status":"active","created_at":"2026-12-25T00:00:00Z"})
}

fn login() -> serde_json::Value {
    json!({"user":user(),"access_token":"a".repeat(64),"token_type":"Bearer","expires_in":3600})
}

fn device(id: &str) -> serde_json::Value {
    json!({"id":id,"device_code":format!("{:010}",id.parse::<u64>().unwrap()),"endpoint_id":"01".repeat(32),"name":"Test","platform":"macos","runtime_version":"0.1.0","created_at":"now","bound_at":"now"})
}

#[tokio::test]
async fn service_restores_session_fetches_pages_and_clears_revoked_state() -> Result<()> {
    let revoked = Arc::new(AtomicBool::new(false));
    let flag = revoked.clone();
    let list_flag = revoked.clone();
    let app = Router::new()
        .route("/api/v1/auth/login", post(|| async { Json(login()) }))
        .route(
            "/api/v1/auth/me",
            get(move || {
                let flag = flag.clone();
                async move {
                    if flag.load(Ordering::SeqCst) {
                        (
                            StatusCode::UNAUTHORIZED,
                            Json(json!({"error":{"code":"unauthorized"}})),
                        )
                            .into_response()
                    } else {
                        Json(user()).into_response()
                    }
                }
            }),
        )
        .route(
            "/api/v1/devices",
            get(
                move |Query(query): Query<std::collections::HashMap<String, String>>| {
                    let flag = list_flag.clone();
                    async move {
                        if flag.load(Ordering::SeqCst) {
                            return (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({"error":{"code":"unauthorized"}})),
                            )
                                .into_response();
                        }
                        if query.contains_key("after_id") {
                            Json(json!({"devices":[device("2")],"next_cursor":null}))
                                .into_response()
                        } else {
                            Json(json!({"devices":[device("1")],"next_cursor":"1"})).into_response()
                        }
                    }
                },
            ),
        );
    let mut server = Server::start(app).await?;
    let result = async {
        let store = Arc::new(MemorySessionStore::default());
        let client = server.client()?;
        let scope = client.server_origin().to_owned();
        let mut service = DeviceService::with_data_dir(
            client.clone(),
            store.clone(),
            tempfile::tempdir()?.path(),
        )
        .await?;
        ensure!(service.restore_session().await?.is_none());
        service.login("alice", "any-test-password").await?;
        ensure!(service.list_devices().await?.len() == 2);
        ensure!(matches!(
            service.login("other", "test").await,
            Err(Error::AlreadyAuthenticated)
        ));
        let mut restored =
            DeviceService::with_data_dir(client, store.clone(), tempfile::tempdir()?.path())
                .await?;
        ensure!(
            restored.restore_session().await?.is_some()
                && restored.current_user().context("missing restored user")?.id == "1"
        );
        let session = store.load(&scope)?.context("missing stored session")?;
        ensure!(
            !format!("{session:?}").contains(&"a".repeat(64)),
            "session Debug leaked its token"
        );
        ensure!(store.load("https://other-server.example/")?.is_none());
        revoked.store(true, Ordering::SeqCst);
        ensure!(
            service
                .list_devices()
                .await
                .is_err_and(|error| error.is_unauthorized())
        );
        ensure!(service.current_user().is_none());
        ensure!(store.load(&scope)?.is_none());
        ensure!(
            restored
                .list_devices()
                .await
                .is_err_and(|error| error.is_unauthorized())
        );
        ensure!(restored.current_user().is_none());
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = server.stop().await;
    result?;
    stopped?;
    Ok(())
}

#[tokio::test]
async fn invalid_challenge_is_not_signed_or_submitted() -> Result<()> {
    let submitted = Arc::new(AtomicUsize::new(0));
    let count = submitted.clone();
    let app = Router::new()
        .route("/api/v1/auth/login", post(|| async { Json(login()) }))
        .route("/api/v1/devices/challenges", post(|| async { Json(json!({"challenge_id":"b".repeat(64),"message":"sign an unrelated message","expires_in":300})) }))
        .route("/api/v1/devices/0123456789/heartbeat/challenges", post(|| async { Json(json!({"challenge_id":"b".repeat(64),"message":"aidesk/device-registration/v1","expires_in":60})) }))
        .route("/api/v1/devices/register", post(move || { let count = count.clone(); async move { count.fetch_add(1,Ordering::SeqCst); StatusCode::INTERNAL_SERVER_ERROR } }));
    let mut server = Server::start(app).await?;
    let result = async {
        let dir = tempfile::tempdir()?;
        let key = dir.path().join("device.key");
        std::fs::write(&key, [7; 32])?;
        let mut service = DeviceService::with_data_dir(
            server.client()?,
            Arc::new(MemorySessionStore::default()),
            dir.path(),
        )
        .await?;
        service.login("alice", "test-password").await?;
        let error = service.bind_device().await;
        ensure!(matches!(error, Err(Error::Identity(_))));
        ensure!(matches!(
            server
                .client()?
                .device_heartbeat("0123456789", &DeviceIdentity::load(&key)?)
                .await,
            Err(Error::Identity(_))
        ));
        ensure!(submitted.load(Ordering::SeqCst) == 0);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = server.stop().await;
    result?;
    stopped?;
    Ok(())
}

#[tokio::test]
async fn registration_validates_input_before_sending_and_normalizes_username() -> Result<()> {
    let submitted = Arc::new(AtomicUsize::new(0));
    let count = submitted.clone();
    let app = Router::new().route(
        "/api/v1/auth/register",
        post(move |Json(body): Json<serde_json::Value>| {
            let count = count.clone();
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                if body["username"] != "alice_01" || body["password"] != "a".repeat(12) {
                    return StatusCode::BAD_REQUEST.into_response();
                }
                Json(user()).into_response()
            }
        }),
    );
    let mut server = Server::start(app).await?;
    let result = async {
        let client = server.client()?;
        for password in ["a".repeat(11), "a".repeat(129)] {
            let error = client.register_account("jikewct", &password).await;
            ensure!(matches!(error, Err(Error::InvalidInput(_))));
        }
        ensure!(matches!(
            client.register_account("a b", &"a".repeat(12)).await,
            Err(Error::InvalidInput(_))
        ));
        ensure!(
            submitted.load(Ordering::SeqCst) == 0,
            "invalid input reached the server"
        );
        client
            .register_account(" Alice_01 ", &"a".repeat(12))
            .await?;
        ensure!(submitted.load(Ordering::SeqCst) == 1);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = server.stop().await;
    result?;
    stopped?;
    Ok(())
}

struct FailingStore;
impl SessionStore for FailingStore {
    fn load(&self, _: &str) -> Result<Option<Session>, StorageError> {
        Ok(None)
    }
    fn save(&self, _: &str, _: &Session) -> Result<(), StorageError> {
        Err(StorageError::Unavailable)
    }
    fn clear(&self, _: &str) -> Result<(), StorageError> {
        Ok(())
    }
}

#[tokio::test]
async fn failed_credential_save_revokes_the_new_session() -> Result<()> {
    let revoked = Arc::new(AtomicUsize::new(0));
    let count = revoked.clone();
    let app = Router::new()
        .route("/api/v1/auth/login", post(|| async { Json(login()) }))
        .route(
            "/api/v1/auth/logout",
            post(move || {
                let count = count.clone();
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    StatusCode::NO_CONTENT
                }
            }),
        );
    let mut server = Server::start(app).await?;
    let result = async {
        let mut service = DeviceService::with_data_dir(
            server.client()?,
            Arc::new(FailingStore),
            tempfile::tempdir()?.path(),
        )
        .await?;
        ensure!(matches!(
            service.login("alice", "test-password").await,
            Err(Error::Storage(_))
        ));
        ensure!(service.current_user().is_none() && revoked.load(Ordering::SeqCst) == 1);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = server.stop().await;
    result?;
    stopped?;
    Ok(())
}

#[tokio::test]
async fn redirects_are_not_followed_and_timeouts_are_bounded() -> Result<()> {
    let captured = Arc::new(AtomicUsize::new(0));
    let count = captured.clone();
    let app = Router::new()
        .route(
            "/api/v1/auth/login",
            post(|| async { axum::response::Redirect::temporary("/capture") }),
        )
        .route(
            "/capture",
            post(move || {
                let count = count.clone();
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    Json(login())
                }
            }),
        )
        .route(
            "/api/v1/auth/register",
            post(|| async {
                tokio::time::sleep(Duration::from_secs(2)).await;
                Json(user())
            }),
        );
    let mut server = Server::start(app).await?;
    let result = async {
        let mut config = ClientConfig::new(&server.url);
        config.use_proxy_env = false;
        config.request_timeout = Duration::from_millis(100);
        let client = AuthClient::new(config)?;
        ensure!(matches!(
            client.login("alice", "test-password").await,
            Err(Error::Api { status: 307, .. })
        ));
        ensure!(captured.load(Ordering::SeqCst) == 0);
        ensure!(matches!(
            client.register_account("alice", "test-password").await,
            Err(Error::Transport(_))
        ));
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let stopped = server.stop().await;
    result?;
    stopped?;
    Ok(())
}

#[test]
fn client_rejects_credential_bearing_or_ambiguous_urls() {
    for url in [
        "ftp://host",
        "https://name:password@host",
        "https://host/prefix",
        "https://host?token=x",
        "https://host#fragment",
    ] {
        assert!(matches!(
            AuthClient::new(ClientConfig::new(url)),
            Err(Error::Configuration(_))
        ));
    }
}

#[test]
fn identity_uses_the_existing_key_and_checks_the_signing_context() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("device.key");
    ensure!(DeviceIdentity::load(&path).is_err() && !path.exists());
    std::fs::write(&path, b"invalid")?;
    ensure!(DeviceIdentity::load(&path).is_err());
    ensure!(std::fs::read(&path)? == b"invalid");
    let secret = iroh_base::SecretKey::from_bytes(&[7; 32]);
    std::fs::write(&path, secret.to_bytes())?;
    let identity = DeviceIdentity::load(&path)?;
    let challenge = "b".repeat(64);
    let message = format!(
        "aidesk/device-registration/v1\n{challenge}\n1\n{}",
        identity.endpoint_id()
    );
    let signature = identity.sign_registration_challenge("1", &challenge, &message)?;
    let heartbeat = format!(
        "aidesk/device-heartbeat/v2\n{challenge}\n0123456789\n{}",
        identity.endpoint_id()
    );
    let heartbeat_signature =
        identity.sign_device_challenge(Some("0123456789"), &challenge, &heartbeat)?;
    let mut heartbeat_bytes = [0; 64];
    for (i, b) in heartbeat_bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&heartbeat_signature[i * 2..i * 2 + 2], 16)?;
    }
    secret.public().verify(
        heartbeat.as_bytes(),
        &iroh_base::Signature::from_bytes(&heartbeat_bytes),
    )?;
    ensure!(
        identity
            .sign_registration_challenge("1", &challenge, &heartbeat)
            .is_err()
    );
    ensure!(
        identity
            .sign_device_challenge(Some("0123456789"), &challenge, &message)
            .is_err()
    );
    ensure!(
        identity
            .sign_device_challenge(Some("0123456780"), &challenge, &heartbeat)
            .is_err()
    );
    let mut bytes = [0; 64];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = u8::from_str_radix(&signature[i * 2..i * 2 + 2], 16)?;
    }
    secret.public().verify(
        message.as_bytes(),
        &iroh_base::Signature::from_bytes(&bytes),
    )?;
    ensure!(
        identity
            .sign_registration_challenge("2", &challenge, &message)
            .is_err()
    );
    ensure!(
        identity
            .sign_registration_challenge("1", &challenge, &format!("{message}\n"))
            .is_err()
    );
    Ok(())
}
