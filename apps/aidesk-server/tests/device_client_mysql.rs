mod common;

use aidesk_device::{
    AuthClient, ClientConfig, DeviceMetadata, DeviceService, Error, MemorySessionStore, Session,
    SessionStore, StorageError,
};
use aidesk_server::{AppState, migrate, router};
use anyhow::{Context, Result, ensure};
use axum::http::{Method, StatusCode};
use serde_json::json;
use sqlx::MySqlPool;
use std::{sync::Arc, time::Duration};

const PASSWORD: &str = "client-integration-password";

struct UnavailableStore;
impl SessionStore for UnavailableStore {
    fn load(&self, _: &str) -> std::result::Result<Option<Session>, StorageError> {
        Err(StorageError::Unavailable)
    }
    fn save(&self, _: &str, _: &Session) -> std::result::Result<(), StorageError> {
        Err(StorageError::Unavailable)
    }
    fn clear(&self, _: &str) -> std::result::Result<(), StorageError> {
        Err(StorageError::Unavailable)
    }
}

async fn exercise(pool: MySqlPool, _: String) -> Result<()> {
    migrate(&pool).await?;
    let app = router(AppState::new(pool.clone(), 3600).await?);
    // Verify the fixture is initialized and create a separate account through
    // the server API. Alice below uses the client over a real TCP listener.
    ensure!(
        common::request(&app, Method::GET, "/health", None, None)
            .await?
            .0
            == StatusCode::OK
    );
    ensure!(
        common::post(
            &app,
            "/api/v1/auth/register",
            json!({"username":"bob","password":PASSWORD})
        )
        .await?
        .0 == StatusCode::CREATED
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let (shutdown, wait) = tokio::sync::oneshot::channel();
    let mut task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async {
                let _ = wait.await;
            })
            .await
    });
    let result = async {
        let mut config = ClientConfig::new(&origin);
        config.use_proxy_env = false;
        let client = AuthClient::new(config)?;
        let scope = client.server_origin().to_owned();
        let alice_store = Arc::new(MemorySessionStore::default());
        let bob_store = Arc::new(MemorySessionStore::default());
        let dir = tempfile::tempdir()?;
        let first_dir = dir.path().join("first");
        let mut alice = DeviceService::with_data_dir(client.clone(), alice_store.clone(), &first_dir);
        let metadata = DeviceMetadata { name:"客户端测试电脑".into(), platform:"macos".into(), runtime_version:"0.1.0".into() };
        let mut without_credentials = DeviceService::with_data_dir(client.clone(), Arc::new(UnavailableStore), &first_dir);
        let independent = without_credentials.heartbeat_local_device(&metadata).await?.context("device heartbeat depends on credential storage")?;
        // A fresh device obtains its code and maintains presence without any
        // account or credential-store entry. Enrollment does not bind it.
        let anonymous = alice.enroll_local_device(&metadata).await?;
        ensure!(anonymous.device_code == independent.device_code);
        ensure!(anonymous.bound_at.is_none());
        ensure!(alice.current_user().is_none() && alice_store.load(&scope)?.is_none());
        ensure!(alice.heartbeat_local_device(&metadata).await?.context("missing device")?.online);
        let bindings: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_devices")
            .fetch_one(&pool).await?;
        ensure!(bindings == 0);
        let user = alice.register_account("alice", PASSWORD).await?;
        alice.login("alice", PASSWORD).await?;
        ensure!(alice.me().await? == user);
        let identity = alice.prepare_local_identity().await?;
        let key_path = identity.key_path.clone();
        let key_bytes = std::fs::read(&key_path)?;
        let registered = alice.register_local_device(&metadata).await?;
        ensure!(registered.device_code == anonymous.device_code && registered.bound_at.is_some());
        let repeated = alice.register_local_device(&metadata).await?;
        ensure!(registered.id == repeated.id && registered.device_code == repeated.device_code);
        ensure!(alice.cached_devices().len() == 1);
        ensure!(alice.refresh_devices().await?.len() == 1);
        let renamed = alice.rename_device(&registered.device_code, "重命名电脑").await?;
        ensure!(renamed.name == "重命名电脑" && alice.cached_devices()[0].name == renamed.name);
        ensure!(alice.device(&registered.device_code).await? == renamed);

        let mut second = DeviceService::with_data_dir(client.clone(), alice_store.clone(), dir.path().join("second"));
        ensure!(second.restore_session().await?);
        let second_device = second.register_local_device(&metadata).await?;
        ensure!(second_device.endpoint_id != identity.endpoint_id);
        ensure!(alice.refresh_devices().await?.len() == 2);
        let online = alice.heartbeat(&registered.device_code).await?;
        ensure!(online.online && online.last_seen_at.is_some());
        ensure!(alice.cached_devices().iter().find(|d| d.device_code == registered.device_code).context("missing device")?.online);
        let mut restored = DeviceService::with_data_dir(client.clone(), alice_store.clone(), &first_dir);
        ensure!(restored.prepare_local_identity().await? == identity);
        ensure!(restored.restore_session().await?);
        ensure!(restored.current_user() == Some(&user));
        ensure!(restored.refresh_devices().await?.len() == 2);
        restored.logout().await?;
        ensure!(restored.heartbeat_local_device(&metadata).await?.context("missing device after logout")?.device_code == registered.device_code);
        ensure!(restored.current_user().is_none() && restored.cached_devices().is_empty());
        ensure!(alice_store.load(&scope)?.is_none());
        ensure!(alice.refresh_devices().await.is_err_and(|error| error.is_unauthorized()));
        ensure!(alice.current_user().is_none() && alice.cached_devices().is_empty());
        alice.login("alice", PASSWORD).await?;
        alice.refresh_devices().await?;
        ensure!(alice.device(&registered.device_code).await?.online, "account logout incorrectly cleared device presence");

        let mut bob = DeviceService::with_data_dir(client.clone(), bob_store.clone(), &first_dir);
        let bob_user = bob.login("bob", PASSWORD).await?;
        ensure!(bob.refresh_devices().await?.is_empty());
        ensure!(matches!(bob.register_local_device(&metadata).await, Err(Error::Api { status:409,.. })));
        ensure!(matches!(bob.device(&registered.device_code).await, Err(Error::Api { status:404,.. })));
        ensure!(bob.current_user().is_some(), "ordinary API error cleared a valid session");
        alice.unbind_device(&registered.device_code).await?;
        ensure!(alice.heartbeat_local_device(&metadata).await?.context("missing unbound device")?.online);
        ensure!(alice.cached_devices().len() == 1);
        let rebound = bob.register_local_device(&metadata).await?;
        ensure!(rebound.id == registered.id && rebound.device_code == registered.device_code);
        sqlx::query("UPDATE users SET status='disabled' WHERE id=?").bind(bob_user.id.parse::<u64>()?).execute(&pool).await?;
        ensure!(bob.me().await.is_err_and(|error| error.is_unauthorized()));
        ensure!(bob.current_user().is_none() && bob.cached_devices().is_empty() && bob_store.load(&scope)?.is_none());
        ensure!(matches!(bob.refresh_devices().await, Err(Error::NotAuthenticated)));

        sqlx::query("UPDATE sessions SET expires_at=TIMESTAMPADD(SECOND,-1,UTC_TIMESTAMP(6)) WHERE user_id=?")
            .bind(user.id.parse::<u64>()?).execute(&pool).await?;
        let mut expired = DeviceService::with_data_dir(client, alice_store.clone(), &first_dir);
        ensure!(!expired.restore_session().await? && alice_store.load(&scope)?.is_none());
        ensure!(alice.refresh_devices().await.is_err_and(|error| error.is_unauthorized()));
        ensure!(std::fs::read(&key_path)? == key_bytes, "registration changed the Node key");
        Ok::<_,anyhow::Error>(())
    }.await;
    let _ = shutdown.send(());
    let stopped = tokio::time::timeout(Duration::from_secs(5), &mut task).await;
    if stopped.is_err() {
        task.abort();
    }
    result?;
    stopped.context("HTTP server shutdown timed out")???;
    Ok(())
}

#[tokio::test]
#[ignore = "requires AIDESK_TEST_DATABASE_URL with CREATE/DROP DATABASE permissions"]
async fn device_client_round_trip_over_http_and_mysql() -> Result<()> {
    common::with_database(exercise).await
}
