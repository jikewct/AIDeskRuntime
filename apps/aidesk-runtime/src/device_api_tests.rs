use super::*;
use crate::ipc;
use aidesk_device::{AuthClient, ClientConfig, MemorySessionStore, SessionStore};
use anyhow::ensure;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::{sync::Notify, task::JoinHandle};

const TOKEN: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const PASSWORD: &str = "test-secret-password";
const CODE: &str = "0123456789";

fn user() -> Value {
    json!({"id":"1","username":"alice","role":"user","status":"active","created_at":"2026-12-25T00:00:00Z"})
}
fn device(endpoint: &str, code: &str) -> Value {
    json!({"id":if code == CODE {"1"} else {"2"},"device_code":code,"endpoint_id":endpoint,"name":"Test device","platform":std::env::consts::OS,"runtime_version":env!("CARGO_PKG_VERSION"),"created_at":"now","bound_at":"now"})
}

#[derive(Clone)]
struct Mock {
    endpoint: String,
    revoked: Arc<AtomicBool>,
    writes: Arc<AtomicUsize>,
    slow: Arc<AtomicBool>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

async fn me(State(s): State<Mock>) -> Response {
    if s.revoked.load(Ordering::SeqCst) {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":{"code":TOKEN}})),
        )
            .into_response()
    } else {
        Json(user()).into_response()
    }
}

async fn challenge(State(s): State<Mock>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["endpoint_id"], s.endpoint);
    let challenge_id = "c".repeat(64);
    let message = format!(
        "aidesk/device-registration/v1\n{challenge_id}\n1\n{}",
        s.endpoint
    );
    Json(json!({"challenge_id":challenge_id,"message":message,"expires_in":30}))
}

async fn register_device(State(s): State<Mock>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["signature"].as_str().unwrap().len(), 128);
    assert_eq!(body["platform"], std::env::consts::OS);
    assert_eq!(body["runtime_version"], env!("CARGO_PKG_VERSION"));
    s.writes.fetch_add(1, Ordering::SeqCst);
    Json(device(&s.endpoint, CODE))
}

async fn heartbeat(State(s): State<Mock>, Json(body): Json<Value>) -> Json<Value> {
    assert_eq!(body["signature"].as_str().unwrap().len(), 128);
    s.writes.fetch_add(1, Ordering::SeqCst);
    let mut d = device(&s.endpoint, CODE);
    d["online"] = json!(true);
    Json(d)
}

async fn list(State(s): State<Mock>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    if q.contains_key("after_id") {
        Json(json!({"devices":[device(&s.endpoint,"0000000002")],"next_cursor":null}))
    } else {
        Json(json!({"devices":[device(&s.endpoint,CODE)],"next_cursor":"1"}))
    }
}

async fn rename(
    State(s): State<Mock>,
    Path(code): Path<String>,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(code, CODE);
    if s.slow.load(Ordering::SeqCst) {
        s.entered.notify_one();
        s.release.notified().await;
    }
    s.writes.fetch_add(1, Ordering::SeqCst);
    let mut d = device(&s.endpoint, &code);
    d["name"] = body["name"].clone();
    Json(d)
}

struct Fixture {
    dir: tempfile::TempDir,
    api: Arc<DeviceApi>,
    mock: Mock,
    store: Arc<MemorySessionStore>,
    ipc: ipc::Server,
    http: JoinHandle<std::io::Result<()>>,
}

impl Fixture {
    async fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let store = Arc::new(MemorySessionStore::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let mut config = ClientConfig::new(format!("http://{}", listener.local_addr()?));
        config.use_proxy_env = false;
        let mut service =
            DeviceService::with_data_dir(AuthClient::new(config)?, store.clone(), dir.path());
        let identity = service.prepare_local_identity().await?;
        let mock = Mock {
            endpoint: identity.endpoint_id.clone(),
            revoked: Arc::new(AtomicBool::new(false)),
            writes: Arc::new(AtomicUsize::new(0)),
            slow: Arc::new(AtomicBool::new(false)),
            entered: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        };
        let app = Router::new()
            .route("/api/v1/auth/register", post(|Json(body): Json<Value>| async move {
                assert_eq!(body["password"], PASSWORD);
                Json(user())
            }))
            .route("/api/v1/auth/login", post(|Json(body): Json<Value>| async move {
                assert_eq!(body["password"], PASSWORD);
                Json(json!({"user":user(),"access_token":TOKEN,"token_type":"Bearer","expires_in":3600}))
            }))
            .route("/api/v1/auth/me", get(me))
            .route("/api/v1/auth/logout", post(|| async { StatusCode::NO_CONTENT }))
            .route("/api/v1/devices", get(list))
            .route("/api/v1/devices/challenges", post(challenge))
            .route("/api/v1/devices/register", post(register_device))
            .route("/api/v1/devices/{code}/heartbeat/challenges", post(|State(s): State<Mock>, Path(code): Path<String>| async move {
                assert_eq!(code, CODE);
                let id = "c".repeat(64);
                Json(json!({"challenge_id":id,"message":format!("aidesk/device-heartbeat/v1\n{id}\n1\n{code}\n{}", s.endpoint),"expires_in":30}))
            }))
            .route("/api/v1/devices/{code}/heartbeat", post(heartbeat))
            .route("/api/v1/devices/{code}", get(|State(s): State<Mock>, Path(code): Path<String>| async move {
                if code == "9999999999" {
                    (StatusCode::FORBIDDEN, Json(json!({"error":{"code":TOKEN}}))).into_response()
                } else {
                    Json(device(&s.endpoint, &code)).into_response()
                }
            }).patch(rename))
            .route("/api/v1/devices/{code}/binding", axum::routing::delete(|State(s): State<Mock>| async move {
                s.writes.fetch_add(1, Ordering::SeqCst);
                StatusCode::NO_CONTENT
            }))
            .with_state(mock.clone());
        let http = tokio::spawn(async move { axum::serve(listener, app).await });
        let api = Arc::new(DeviceApi::new(service)?);
        let ipc = ipc::Server::start(
            Arc::new(|line| Ok(format!("ok\t{line}"))),
            &identity.key_path,
            identity.endpoint_id,
            api.clone(),
        )
        .await?;
        Ok(Self {
            dir,
            api,
            mock,
            store,
            ipc,
            http,
        })
    }
    async fn raw(&self, text: String) -> Result<Value> {
        let client =
            ipc::Client::load(&self.api.identity.key_path, &self.api.identity.endpoint_id)?;
        let result = tokio::task::spawn_blocking(move || client.request(&text)).await??;
        ensure!(
            !result.contains(TOKEN) && !result.contains(PASSWORD),
            "IPC leaked a credential"
        );
        Ok(serde_json::from_str(&result)?)
    }
    async fn call(&self, method: &str, params: Value) -> Result<Value> {
        let response = self
            .raw(json!({"version":1,"id":"test-1","method":method,"params":params}).to_string())
            .await?;
        ensure!(response["version"] == 1 && response["id"] == "test-1");
        Ok(response)
    }
    async fn login(&self) -> Result<()> {
        let r = self
            .call(
                "auth.login",
                json!({"username":"alice","password":PASSWORD}),
            )
            .await?;
        ensure!(r["result"]["username"] == "alice", "{r}");
        Ok(())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.http.abort();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn account_and_device_methods_round_trip_through_authenticated_ipc() -> Result<()> {
    let f = Fixture::new().await?;
    let key = std::fs::read(&f.api.identity.key_path)?;
    let info = f.call("runtime.info", json!({})).await?;
    ensure!(info["result"]["api_version"] == 1);
    ensure!(info["result"]["server_origin"] == f.api.origin);
    let identity = f.call("device.identity", json!({})).await?;
    ensure!(identity["result"]["endpoint_id"] == f.mock.endpoint);
    ensure!(f.call("auth.restore", json!({})).await?["result"]["authenticated"] == false);
    ensure!(f.call("device.list", json!({})).await?["error"]["code"] == "not_authenticated");
    ensure!(
        f.call(
            "auth.register",
            json!({"username":"alice","password":PASSWORD})
        )
        .await?["result"]["username"]
            == "alice"
    );
    f.login().await?;
    ensure!(
        f.call(
            "auth.login",
            json!({"username":"alice","password":PASSWORD})
        )
        .await?["error"]["code"]
            == "already_authenticated"
    );
    ensure!(f.call("auth.restore", json!({})).await?["result"]["authenticated"] == true);
    ensure!(f.call("auth.me", json!({})).await?["result"]["username"] == "alice");
    ensure!(
        f.call("device.register", json!({"name":"Local"})).await?["result"]["endpoint_id"]
            == f.mock.endpoint
    );
    let list = f.call("device.list", json!({})).await?;
    ensure!(list["result"].as_array().unwrap().len() == 2);
    ensure!(list["result"][0]["device_code"] == CODE);
    ensure!(
        f.call("device.get", json!({"device_code":CODE})).await?["result"]["device_code"] == CODE
    );
    ensure!(
        f.call(
            "device.rename",
            json!({"device_code":CODE,"name":"Renamed"})
        )
        .await?["result"]["name"]
            == "Renamed"
    );
    ensure!(
        f.call("device.heartbeat", json!({"device_code":CODE}))
            .await?["result"]["online"]
            == true
    );
    ensure!(
        f.call("device.unbind", json!({"device_code":CODE}))
            .await?
            .get("error")
            .is_none()
    );
    ensure!(f.mock.writes.load(Ordering::SeqCst) == 4);
    ensure!(
        f.call("auth.logout", json!({}))
            .await?
            .get("error")
            .is_none()
    );
    ensure!(f.store.load(&f.api.origin)?.is_none());
    ensure!(f.call("auth.restore", json!({})).await?["result"]["authenticated"] == false);
    ensure!(std::fs::read(&f.api.identity.key_path)? == key);
    f.ipc.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejects_bad_requests_and_observes_shared_logout_and_revocation() -> Result<()> {
    let f = Fixture::new().await?;
    for (request,code) in [
        ("{broken".to_owned(),"invalid_request"),
        (json!({"version":2,"id":"version","method":"auth.login","params":{"password":PASSWORD}}).to_string(),"unsupported_version"),
        (json!({"version":1,"id":"method","method":"unknown"}).to_string(),"method_not_found"),
        (json!({"version":1,"id":"shape","method":"auth.login","params":{"username":12,"password":PASSWORD}}).to_string(),"invalid_params"),
        (json!({"version":1,"id":"code","method":"device.get","params":{"device_code":1234567890u64}}).to_string(),"invalid_params"),
        (json!({"version":1,"id":"code","method":"device.get","params":{"device_code":"123"}}).to_string(),"invalid_params"),
        (json!({"version":1,"id":"scope","method":"device.list","params":{"server":"https://other.example"}}).to_string(),"invalid_params"),
        (json!({"version":1,"id":"key","method":"device.register","params":{"name":"test","key":"other.key"}}).to_string(),"invalid_params"),
    ] {let response=f.raw(request).await?;ensure!(response["error"]["code"]==code,"{response}");ensure!(response.get("result").is_none());}
    f.login().await?;
    let session = f.store.load(&f.api.origin)?.unwrap();
    f.store.clear(&f.api.origin)?; // Simulate another CLI logging out.
    ensure!(f.call("device.list", json!({})).await?["error"]["code"] == "not_authenticated");
    f.store.save(&f.api.origin, &session)?; // Another CLI logs in again.
    ensure!(f.call("auth.restore", json!({})).await?["result"]["authenticated"] == true);
    let forbidden = f
        .call("device.get", json!({"device_code":"9999999999"}))
        .await?;
    ensure!(forbidden["error"]["code"] == "forbidden" && forbidden["error"]["status"] == 403);
    let mut expired = session;
    expired.expires_at = 0;
    f.store.save(&f.api.origin, &expired)?;
    ensure!(f.call("auth.restore", json!({})).await?["result"]["authenticated"] == false);
    ensure!(f.store.load(&f.api.origin)?.is_none());
    f.login().await?;
    f.mock.revoked.store(true, Ordering::SeqCst);
    ensure!(f.call("auth.restore", json!({})).await?["result"]["authenticated"] == false);
    ensure!(f.store.load(&f.api.origin)?.is_none());
    f.ipc.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_device_writes_are_rejected_and_shutdown_drains_accepted_write() -> Result<()> {
    let f = Fixture::new().await?;
    f.login().await?;
    f.mock.slow.store(true, Ordering::SeqCst);
    let path = f.api.identity.key_path.clone();
    let endpoint = f.mock.endpoint.clone();
    let request = tokio::task::spawn_blocking(move || -> Result<String> {
        ipc::Client::load(&path,&endpoint)?.request(&json!({"version":1,"id":"slow","method":"device.rename","params":{"device_code":CODE,"name":"Slow"}}).to_string())
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), f.mock.entered.notified()).await?;
    ensure!(f.call("device.unbind", json!({"device_code":CODE})).await?["error"]["code"] == "busy");
    // Neither local identity reads nor the existing rc channel waits for HTTP.
    ensure!(
        f.call("device.identity", json!({})).await?["result"]["endpoint_id"] == f.mock.endpoint
    );
    let client = ipc::Client::load(&f.api.identity.key_path, &f.mock.endpoint)?;
    ensure!(tokio::task::spawn_blocking(move || client.request("peek")).await?? == "ok\tpeek");
    let release = f.mock.release.clone();
    let unblock = async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        release.notify_one();
    };
    tokio::join!(f.ipc.stop(), unblock);
    let response: Value = serde_json::from_str(&request.await??)?;
    ensure!(response["result"]["name"] == "Slow");
    ensure!(f.mock.writes.load(Ordering::SeqCst) == 1);
    ensure!(!f.dir.path().join("node-ipc.json").exists());
    Ok(())
}
