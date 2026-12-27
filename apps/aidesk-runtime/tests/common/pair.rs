use aidesk_device::LocalDeviceInfo;
use anyhow::{Context, Result, ensure};
use rc_ident::conn_code::ConnCode;
use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};
use tokio::time::{sleep, timeout};

// Pair through the authenticated rc wire protocol without exposing Host internals.
pub fn ask(node: &LocalDeviceInfo, request: &str) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Descriptor {
        address: SocketAddr,
        token: [u8; 32],
        endpoint_id: String,
    }
    let desc: Descriptor =
        serde_json::from_slice(&fs::read(node.key_path.with_file_name("node-ipc.json"))?)?;
    ensure!(desc.address.ip().is_loopback() && desc.endpoint_id == node.endpoint_id);
    let mut socket = TcpStream::connect_timeout(&desc.address, Duration::from_secs(5))?;
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    socket.write_all(&desc.token)?;
    socket.write_all(&(request.len() as u32).to_be_bytes())?;
    socket.write_all(request.as_bytes())?;
    let mut size = [0; 4];
    socket.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    ensure!(size <= 4 * 1024 * 1024);
    let mut response = vec![0; size];
    socket.read_exact(&mut response)?;
    String::from_utf8(response)?
        .strip_prefix("ok\t")
        .map(str::to_owned)
        .context("test node request failed")
}

pub async fn pair(controller: &LocalDeviceInfo, host: &LocalDeviceInfo) -> Result<()> {
    let issued = ask(host, "code")?;
    let (mut code, _) = ConnCode::find(&issued).context("missing connection code")?;
    code.addrs
        .retain(|address| address.is_ipv4() && !address.ip().is_loopback());
    ensure!(
        !code.addrs.is_empty(),
        "test requires a non-loopback IPv4 interface"
    );
    ask(controller, &format!("paste\t{}", code.encode()))?;
    timeout(Duration::from_secs(20), async {
        loop {
            let snapshot = ask(controller, "peek")?;
            if snapshot.lines().any(|line| {
                let fields: Vec<_> = line.split('\t').collect();
                fields.get(1) == Some(&host.endpoint_id.as_str())
                    && fields.get(5) == Some(&"online")
            }) {
                return Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    Ok(())
}

pub const CODE: &str = "0123456789";

// Only the account directory is simulated. Both rc nodes and the command are real.
pub async fn controller_with_target(
    path: &std::path::Path,
    target: &LocalDeviceInfo,
) -> Result<(
    aidesk_device::DeviceService,
    tokio::task::JoinHandle<std::io::Result<()>>,
)> {
    use aidesk_device::{
        AuthClient, ClientConfig, DeviceService, MemorySessionStore, SessionStore,
    };
    use axum::{Json, Router, routing::get};
    use serde_json::json;
    use std::{
        sync::Arc,
        time::{SystemTime, UNIX_EPOCH},
    };
    fs::create_dir_all(path)?;
    fs::write(
        path.join("settings.txt"),
        "public_relays=0\nlan_visible=0\n",
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut config = ClientConfig::new(format!("http://{}", listener.local_addr()?));
    config.use_proxy_env = false;
    let client = AuthClient::new(config)?;
    let store = Arc::new(MemorySessionStore::default());
    let user =
        json!({"id":"1","username":"alice","role":"user","status":"active","created_at":"now"});
    store.save(
        client.server_origin(),
        &serde_json::from_value(json!({
            "user": user, "access_token":"a".repeat(64),
            "expires_at":SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()+3600
        }))?,
    )?;
    let device = json!({"id":"2","device_code":CODE,"name":"Target","platform":std::env::consts::OS,
        "endpoint_id":target.endpoint_id,"runtime_version":"1","created_at":"now"});
    let page = json!({"devices":[device],"next_cursor":null});
    let app = Router::new()
        .route("/api/v1/auth/me", get(move || async move { Json(user) }))
        .route("/api/v1/devices", get(move || async move { Json(page) }))
        .route(
            "/api/v1/devices/0123456789",
            get(move || async move { Json(device) }),
        );
    let http = tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((
        DeviceService::with_data_dir(client, store, path).await?,
        http,
    ))
}
