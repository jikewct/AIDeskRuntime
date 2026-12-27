use super::*;
use crate::ipc;
use aidesk_device::{AuthClient, ClientConfig, MemorySessionStore, SessionStore};
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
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
    bound: Arc<AtomicBool>,
    second_account: Arc<AtomicBool>,
    conflict: Arc<AtomicBool>,
    unavailable: Arc<AtomicBool>,
    forgotten: Arc<AtomicBool>,
    writes: Arc<AtomicUsize>,
    registrations: Arc<AtomicUsize>,
    enrollments: Arc<AtomicUsize>,
    slow: Arc<AtomicBool>,
    entered: Arc<Notify>,
    release: Arc<Notify>,
}

async fn me(State(s): State<Mock>) -> Response {
    if s.unavailable.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if s.revoked.load(Ordering::SeqCst) {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({"error":{"code":TOKEN}})),
        )
            .into_response()
    } else {
        let mut profile = user();
        if s.second_account.load(Ordering::SeqCst) {
            profile["id"] = json!("2");
            profile["username"] = json!("bob");
        }
        Json(profile).into_response()
    }
}

async fn challenge(
    State(s): State<Mock>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Json<Value> {
    assert_eq!(body["endpoint_id"], s.endpoint);
    let challenge_id = "c".repeat(64);
    let message = if headers.contains_key("authorization") {
        format!(
            "aidesk/device-registration/v1\n{challenge_id}\n1\n{}",
            s.endpoint
        )
    } else {
        format!(
            "aidesk/device-registration/v2\n{challenge_id}\n{}",
            s.endpoint
        )
    };
    Json(json!({"challenge_id":challenge_id,"message":message,"expires_in":30}))
}

async fn register_device(
    State(s): State<Mock>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(body["signature"].as_str().unwrap().len(), 128);
    assert_eq!(body["platform"], std::env::consts::OS);
    assert_eq!(body["runtime_version"], env!("CARGO_PKG_VERSION"));
    s.writes.fetch_add(1, Ordering::SeqCst);
    let mut result = device(&s.endpoint, CODE);
    if headers.contains_key("authorization") {
        if s.conflict.load(Ordering::SeqCst) {
            return StatusCode::CONFLICT.into_response();
        }
        s.registrations.fetch_add(1, Ordering::SeqCst);
        s.bound.store(true, Ordering::SeqCst);
    } else {
        s.enrollments.fetch_add(1, Ordering::SeqCst);
        result["bound_at"] = Value::Null;
    }
    Json(result).into_response()
}

async fn heartbeat(
    State(s): State<Mock>,
    Path(code): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    if s.forgotten.swap(false, Ordering::SeqCst) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if s.unavailable.load(Ordering::SeqCst) {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    assert_eq!(body["signature"].as_str().unwrap().len(), 128);
    s.writes.fetch_add(1, Ordering::SeqCst);
    let mut d = device(&s.endpoint, &code);
    d["online"] = json!(true);
    Json(d).into_response()
}

async fn list(State(s): State<Mock>, Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    if s.second_account.load(Ordering::SeqCst) {
        return Json(json!({"devices":[device(&s.endpoint, CODE)],"next_cursor":null}));
    }
    if !s.bound.load(Ordering::SeqCst) {
        return Json(json!({"devices":[device(&"11".repeat(32), CODE)],"next_cursor":null}));
    }
    if q.contains_key("after_id") {
        Json(json!({"devices":[device(&"11".repeat(32),"0000000002")],"next_cursor":null}))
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
        let service =
            DeviceService::with_data_dir(AuthClient::new(config)?, store.clone(), dir.path())
                .await?;
        let identity = service.local_device_info();
        let mock = Mock {
            endpoint: identity.endpoint_id.clone(),
            revoked: Arc::new(AtomicBool::new(false)),
            bound: Arc::new(AtomicBool::new(true)),
            second_account: Arc::new(AtomicBool::new(false)),
            conflict: Arc::new(AtomicBool::new(false)),
            unavailable: Arc::new(AtomicBool::new(false)),
            forgotten: Arc::new(AtomicBool::new(false)),
            writes: Arc::new(AtomicUsize::new(0)),
            registrations: Arc::new(AtomicUsize::new(0)),
            enrollments: Arc::new(AtomicUsize::new(0)),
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
            .route("/api/v1/devices/{code}/heartbeat/challenges", post(|State(s): State<Mock>, Path(code): Path<String>, headers: HeaderMap| async move {
                assert!(!headers.contains_key("authorization"));
                assert_eq!(code, CODE);
                let id = "c".repeat(64);
                let message = format!("aidesk/device-heartbeat/v2\n{id}\n{code}\n{}", s.endpoint);
                Json(json!({"challenge_id":id,"message":message,"expires_in":30}))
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
        let api = Arc::new(DeviceApi::new(service));
        let ipc = ipc::Server::start(
            Arc::new(|line| Ok(format!("ok\t{line}"))),
            &identity.key_path,
            identity.endpoint_id,
            Arc::new(crate::runtime_api::RuntimeApi::new(api.clone())),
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
        ensure!(
            r["result"]["user"]["username"] == "alice" && r["result"]["device_bound"] == true,
            "{r}"
        );
        Ok(())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.http.abort();
    }
}

#[tokio::test]
async fn project_ipc_rejects_malformed_routes_and_unknown_fields() -> Result<()> {
    let f = Fixture::new().await?;
    for params in [
        json!({"device_code":null}),
        json!({"device_code":123}),
        json!({"device_code":"123"}),
        json!({"expected_endpoint_id":"id"}),
        json!({"extra":true}),
        json!([]),
    ] {
        assert_eq!(
            f.call("project.list", params).await?["error"]["code"],
            "invalid_params"
        );
    }
    assert_eq!(
        f.call("project.unknown", json!({})).await?["error"]["code"],
        "method_not_found"
    );
    assert_eq!(
        f.call("project.list", json!({})).await?["result"],
        json!([])
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn typed_client_uses_host_account_and_configuration() -> Result<()> {
    let f = Fixture::new().await?;
    let client = crate::RuntimeClient::connect(Some(f.dir.path())).await?;
    ensure!(client.server_origin() == f.api.origin);
    ensure!(client.identity() == f.api.identity());
    ensure!(client.info().await?.methods.len() == METHODS.len());
    ensure!(!client.restore().await?.authenticated);
    ensure!(client.register("alice", PASSWORD).await?.username == "alice");
    ensure!(client.get_device_code().await? == CODE);
    ensure!(client.status().await?.user.is_none());
    ensure!(client.login("alice", PASSWORD).await?.device_bound);
    let status = client.status().await?;
    ensure!(status.user.unwrap().username == "alice");
    ensure!(status.device_code.as_deref() == Some(CODE));
    ensure!(status.heartbeat.device_code == status.device_code);
    ensure!(!status.node_running);
    let remote = client.remote();
    ensure!(remote.resolve("123").await.is_err());
    ensure!(remote.exec(CODE, " ", Default::default()).await.is_err());
    let error = remote.resolve("9999999999").await.err().unwrap();
    ensure!(error.downcast_ref::<crate::RemoteError>().unwrap().status == Some(403));
    ensure!(client.me().await?.username == "alice");
    ensure!(client.bind_device().await?.device_code == CODE);
    ensure!(client.list_devices().await?.len() == 2);
    ensure!(client.directory().await?.devices.len() == 2);
    ensure!(client.rename_device(CODE, "Renamed").await?.name == "Renamed");
    ensure!(client.device(CODE).await?.endpoint_id == f.mock.endpoint);
    ensure!(client.heartbeat().await?.online);
    ensure!(client.heartbeat_status().await?.device_code.as_deref() == Some(CODE));
    let error = client.device("9999999999").await.unwrap_err();
    let remote = error.downcast_ref::<crate::RemoteError>().unwrap();
    ensure!(remote.code == "forbidden" && remote.status == Some(403));
    client.unbind_device(CODE).await?;
    client.logout().await?;
    ensure!(client.status().await?.user.is_none());
    ensure!(f.store.load(&f.api.origin)?.is_none());
    ensure!(client.device(CODE).await.is_err());
    f.ipc.stop().await;
    Ok(())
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
    ensure!(f.call("device.code", json!({})).await?["result"]["device_code"] == CODE);
    let list = f.call("device.list", json!({})).await?;
    ensure!(list["result"].as_array().unwrap().len() == 2);
    ensure!(list["result"][0]["device_code"] == CODE);
    ensure!(list["result"][0]["is_current"] == true && list["result"][1]["is_current"] == false);
    let directory = f.call("device.directory", json!({})).await?;
    ensure!(directory["result"]["user"]["username"] == "alice");
    ensure!(directory["result"]["devices"] == list["result"]);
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
    ensure!(f.call("device.heartbeat", json!({})).await?["result"]["online"] == true);
    ensure!(
        f.call("device.unbind", json!({"device_code":CODE}))
            .await?
            .get("error")
            .is_none()
    );
    ensure!(f.mock.writes.load(Ordering::SeqCst) == 5);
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
        (json!({"version":1,"id":"key","method":"device.code","params":{"name":"test","key":"other.key"}}).to_string(),"invalid_params"),
    ] {let response=f.raw(request).await?;ensure!(response["error"]["code"]==code,"{response}");ensure!(response.get("result").is_none());}
    f.login().await?;
    let session = f.store.load(&f.api.origin)?.unwrap();
    f.store.clear(&f.api.origin)?; // Simulate another CLI logging out.
    ensure!(f.call("runtime.status", json!({})).await?["result"]["user"]["username"] == "alice");
    f.api.refresh_account_peers().await;
    ensure!(f.call("runtime.status", json!({})).await?["result"]["user"].is_null());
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

#[tokio::test]
async fn concurrent_remote_routes_wait_for_device_lookup() -> Result<()> {
    let f = Fixture::new().await?;
    f.login().await?;
    let (list, send, status) = tokio::join!(
        f.api.resolve_endpoint(CODE.into()),
        f.api.resolve_endpoint(CODE.into()),
        f.api.resolve_endpoint(CODE.into()),
    );
    for result in [list, send, status] {
        ensure!(result.is_ok_and(|endpoint| endpoint == f.mock.endpoint));
    }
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
    // Snapshot reads must finish while the HTTP write is still blocked.
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        f.call("runtime.status", json!({})),
    )
    .await??;
    ensure!(status["result"]["user"]["username"] == "alice");
    ensure!(status["result"]["device_code"] == CODE);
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
    ensure!(f.mock.writes.load(Ordering::SeqCst) == 3);
    ensure!(!f.dir.path().join("node-ipc.json").exists());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_heartbeat_is_independent_of_binding_and_account_session() -> Result<()> {
    let f = Fixture::new().await?;
    let first = f.api.heartbeat_tick().await.unwrap();
    ensure!(first.device_code == CODE && first.online);
    ensure!(f.mock.enrollments.load(Ordering::SeqCst) == 1);
    ensure!(f.mock.registrations.load(Ordering::SeqCst) == 0);
    f.login().await?;
    ensure!(f.api.heartbeat_tick().await.unwrap().online);
    f.mock.bound.store(false, Ordering::SeqCst);
    ensure!(f.api.heartbeat_tick().await.unwrap().online);
    ensure!(
        f.mock.registrations.load(Ordering::SeqCst) == 1,
        "explicit unbinding was reversed"
    );
    let service = f.api.service.lock().await;
    ensure!(f.api.heartbeat_tick().await.unwrap_err().code == "busy");
    drop(service);
    f.mock.revoked.store(true, Ordering::SeqCst);
    ensure!(f.api.heartbeat_tick().await.unwrap().online);
    ensure!(f.call("auth.restore", json!({})).await?["result"]["authenticated"] == false);
    f.mock.revoked.store(false, Ordering::SeqCst);
    f.login().await?;
    f.store.clear(&f.api.origin)?;
    ensure!(f.api.heartbeat_tick().await.unwrap().device_code == CODE);
    ensure!(f.mock.enrollments.load(Ordering::SeqCst) == 1);
    Ok(())
}

async fn wait_heartbeat(f: &Fixture, state: &str) -> Result<()> {
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while f.api.heartbeat_status().state != state {
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registration_and_manual_heartbeat_work_without_an_account() -> Result<()> {
    let f = Fixture::new().await?;
    f.mock.bound.store(false, Ordering::SeqCst);
    let registered = f.call("device.code", json!({})).await?;
    ensure!(registered["result"]["device_code"] == CODE);
    ensure!(f.call("device.code", json!({})).await?["result"] == registered["result"]);
    ensure!(f.mock.enrollments.load(Ordering::SeqCst) == 1);
    ensure!(f.call("runtime.info", json!({})).await?["result"]["heartbeat"]["device_code"] == CODE);
    ensure!(f.call("device.heartbeat", json!({})).await?["result"]["online"] == true);
    ensure!(f.call("auth.restore", json!({})).await?["result"]["authenticated"] == false);
    ensure!(f.call("device.bind", json!({})).await?["error"]["code"] == "not_authenticated");
    ensure!(f.mock.registrations.load(Ordering::SeqCst) == 0);
    ensure!(!f.mock.bound.load(Ordering::SeqCst));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_heartbeat_retries_renews_and_stops_without_duplicate_writes() -> Result<()> {
    use crate::heartbeat::Heartbeat;
    use std::time::Duration;
    let f = Fixture::new().await?;
    f.login().await?;
    f.mock.unavailable.store(true, Ordering::SeqCst);
    let worker = Heartbeat::start_with_timing(
        f.api.clone(),
        Duration::from_millis(30),
        Duration::from_millis(10),
    );
    wait_heartbeat(&f, "retrying").await?;
    let status = f.call("device.heartbeat.status", json!({})).await?;
    ensure!(status["result"]["error"] == "server_error");
    ensure!(
        status["result"]["device_code"] == CODE,
        "registration code disappeared during a heartbeat retry"
    );
    f.mock.unavailable.store(false, Ordering::SeqCst);
    wait_heartbeat(&f, "online").await?;
    ensure!(f.api.heartbeat_status().last_success_at.is_some());
    tokio::time::timeout(Duration::from_secs(3), async {
        while f.mock.writes.load(Ordering::SeqCst) < 4 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await?;
    f.store.clear(&f.api.origin)?;
    tokio::time::sleep(Duration::from_millis(80)).await;
    ensure!(f.api.heartbeat_status().state == "online");
    ensure!(f.api.heartbeat_status().device_code.as_deref() == Some(CODE));
    ensure!(f.api.heartbeat_status().last_success_at.is_some());
    worker.stop().await;
    ensure!(f.api.heartbeat_status().state == "stopped");
    f.login().await?;
    let writes = f.mock.writes.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(100)).await;
    ensure!(
        f.mock.writes.load(Ordering::SeqCst) == writes,
        "stopped worker must not resume on login"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn automatic_heartbeat_keeps_device_code_after_an_external_account_switch() -> Result<()> {
    let f = Fixture::new().await?;
    f.login().await?;
    ensure!(f.api.heartbeat_tick().await.unwrap().device_code == CODE);
    let session = f.store.load(&f.api.origin)?.unwrap();
    let mut value = serde_json::to_value(session)?;
    value["access_token"] = json!("b".repeat(64));
    value["user"]["id"] = json!("2");
    value["user"]["username"] = json!("bob");
    let switched = serde_json::from_value(value)?;
    f.store.save(&f.api.origin, &switched)?;
    f.mock.second_account.store(true, Ordering::SeqCst);
    let device = f.api.heartbeat_tick().await.unwrap();
    ensure!(device.device_code == CODE && device.online);
    ensure!(f.api.service.lock().await.current_user().unwrap().username == "alice");
    f.api.refresh_account_peers().await;
    ensure!(f.api.service.lock().await.current_user().unwrap().username == "bob");
    ensure!(f.mock.enrollments.load(Ordering::SeqCst) == 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn first_start_enrolls_without_login_and_preserves_unbinding_across_restart() -> Result<()> {
    let f = Fixture::new().await?;
    f.mock.bound.store(false, Ordering::SeqCst);
    let device = f.api.heartbeat_tick().await.unwrap();
    ensure!(device.device_code == CODE && device.online);
    ensure!(f.mock.enrollments.load(Ordering::SeqCst) == 1);
    ensure!(f.mock.registrations.load(Ordering::SeqCst) == 0);
    ensure!(!f.mock.bound.load(Ordering::SeqCst));
    f.login().await?;
    ensure!(f.api.heartbeat_tick().await.unwrap().online);
    ensure!(f.mock.registrations.load(Ordering::SeqCst) == 1);
    f.api.heartbeat_tick().await.unwrap();
    ensure!(f.mock.enrollments.load(Ordering::SeqCst) == 1);
    f.mock.bound.store(false, Ordering::SeqCst);
    ensure!(f.api.heartbeat_tick().await.unwrap().online);
    let mut config = ClientConfig::new(&f.api.origin);
    config.use_proxy_env = false;
    let service =
        DeviceService::with_data_dir(AuthClient::new(config)?, f.store.clone(), f.dir.path())
            .await?;
    let restarted = DeviceApi::new(service);
    ensure!(restarted.heartbeat_tick().await.unwrap().device_code == CODE);
    restarted.refresh_account_peers().await;
    ensure!(!f.dir.path().join("registrations").exists());
    ensure!(f.mock.enrollments.load(Ordering::SeqCst) == 2);
    ensure!(
        f.mock.registrations.load(Ordering::SeqCst) == 1,
        "restart rebound an explicitly unbound device"
    );
    let registration = f.call("device.bind", json!({})).await?;
    ensure!(registration["result"]["device_code"] == CODE);
    ensure!(restarted.heartbeat_tick().await.unwrap().online);
    ensure!(f.mock.registrations.load(Ordering::SeqCst) == 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verified_membership_reaches_node_and_is_cleared_after_logout() -> Result<()> {
    let f = Fixture::new().await?;
    let updates = Arc::new(std::sync::Mutex::new(Vec::<Vec<String>>::new()));
    let received = updates.clone();
    f.api.set_peer_sync(Some(Arc::new(move |peers| {
        received.lock().unwrap().push(peers.to_vec());
        Ok(())
    })));
    f.login().await?;
    f.api.refresh_account_peers().await;
    ensure!(updates.lock().unwrap().last() == Some(&vec!["11".repeat(32)]));
    f.store.clear(&f.api.origin)?;
    ensure!(f.api.heartbeat_tick().await.unwrap().online);
    f.api.refresh_account_peers().await;
    ensure!(updates.lock().unwrap().last().unwrap().is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binding_conflict_preserves_login_and_does_not_retry_in_background() -> Result<()> {
    let f = Fixture::new().await?;
    f.mock.conflict.store(true, Ordering::SeqCst);
    let response = f
        .call(
            "auth.login",
            json!({"username":"alice","password":PASSWORD}),
        )
        .await?;
    let result = &response["result"];
    ensure!(
        result["user"]["username"] == "alice" && result["device_bound"] == false,
        "{response}"
    );
    ensure!(result["binding_error"]["code"] == "conflict");
    ensure!(f.store.load(&f.api.origin)?.is_some());
    f.mock.conflict.store(false, Ordering::SeqCst);
    f.api.refresh_account_peers().await;
    f.api.heartbeat_tick().await.unwrap();
    ensure!(f.mock.registrations.load(Ordering::SeqCst) == 0);
    ensure!(f.call("device.bind", json!({})).await?["result"]["device_code"] == CODE);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_device_reenrolls_with_the_original_key() -> Result<()> {
    let f = Fixture::new().await?;
    let key = std::fs::read(&f.api.identity.key_path)?;
    f.api.heartbeat_tick().await.unwrap();
    f.mock.forgotten.store(true, Ordering::SeqCst);
    ensure!(f.api.heartbeat_tick().await.unwrap_err().code == "not_found");
    ensure!(f.api.heartbeat_status().device_code.is_none());
    ensure!(f.api.heartbeat_tick().await.unwrap().online);
    ensure!(f.mock.enrollments.load(Ordering::SeqCst) == 2);
    ensure!(std::fs::read(&f.api.identity.key_path)? == key);
    Ok(())
}
