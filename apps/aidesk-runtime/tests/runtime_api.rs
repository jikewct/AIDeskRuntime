use aidesk_device::{AuthClient, ClientConfig, DeviceService, MemorySessionStore, SessionStore};
use aidesk_runtime::Host;
use anyhow::{Result, ensure};
use axum::{
    Json, Router,
    http::StatusCode,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    process::Command,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_uses_host_configuration_and_shared_session_for_remote_targets() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("settings.txt"),
        "public_relays=0\nlan_visible=0\n",
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut config = ClientConfig::new(format!("http://{}", listener.local_addr()?));
    config.use_proxy_env = false;
    let client = AuthClient::new(config)?;
    let store = Arc::new(MemorySessionStore::default());
    let service = DeviceService::with_data_dir(client.clone(), store.clone(), dir.path()).await?;
    let user =
        json!({"id":"1","username":"alice","role":"user","status":"active","created_at":"now"});
    let device = json!({"id":"1","device_code":"0123456789","name":"Local","platform":"linux",
        "endpoint_id":service.local_device_info().endpoint_id,"runtime_version":"1","created_at":"now"});
    store.save(
        client.server_origin(),
        &serde_json::from_value(json!({
            "user": user, "access_token":"a".repeat(64),
            "expires_at":SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()+3600
        }))?,
    )?;
    let page = json!({"devices":[device],"next_cursor":null});
    let app = Router::new()
        .route("/api/v1/auth/me", get(move || async move { Json(user) }))
        .route(
            "/api/v1/auth/logout",
            post(|| async { StatusCode::NO_CONTENT }),
        )
        .route("/api/v1/devices", get(move || async move { Json(page) }))
        .route(
            "/api/v1/devices/0123456789",
            get(|| async { StatusCode::FORBIDDEN }).patch(
                move |Json(body): Json<Value>| async move {
                    let mut renamed = device;
                    renamed["name"] = body["name"].clone();
                    Json(renamed)
                },
            ),
        );
    let http = tokio::spawn(async move { axum::serve(listener, app).await });
    let host = Host::start(service, &[]).await?;
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
            .args(["--server", "invalid-account-origin", "--data-dir"])
            .arg(dir.path())
            .args(args)
            .output()
    };
    let read = |args: &[&str]| -> Result<Value> {
        let output = cli(args)?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_slice(&output.stdout)?)
    };
    ensure!(read(&["host-status"])?["endpoint_id"] == host.endpoint_id());
    ensure!(read(&["me"])?["username"] == "alice");
    let status = read(&["status"])?;
    ensure!(status["node_running"] == true && status["endpoint_id"] == host.endpoint_id());
    ensure!(status["version"] == env!("CARGO_PKG_VERSION"));
    ensure!(status["user"]["username"] == "alice");
    ensure!(read(&["devices"])?[0]["is_current"] == true);
    ensure!(read(&["rename-device", "0123456789", "--name", "Renamed"])?["name"] == "Renamed");
    let denied = cli(&["exec", "0123456789", "hostname"])?;
    ensure!(
        denied.status.code() == Some(255)
            && String::from_utf8_lossy(&denied.stderr).contains("forbidden")
    );
    ensure!(cli(&["logout"])?.status.success());
    ensure!(read(&["status"])?["user"].is_null());
    ensure!(store.load(client.server_origin())?.is_none());
    let logged_out = cli(&["shell", "0123456789"])?;
    ensure!(
        logged_out.status.code() == Some(255)
            && String::from_utf8_lossy(&logged_out.stderr).contains("not_authenticated")
    );
    host.stop().await;
    http.abort();
    Ok(())
}
