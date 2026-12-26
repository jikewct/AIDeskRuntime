use aidesk_device::{Device, LocalDeviceInfo, User};
use aidesk_rc::{LobbyDevice, LobbyDirectory};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::{Arc, RwLock};
use tokio::{
    sync::Notify,
    task::JoinHandle,
    time::{Duration, MissedTickBehavior},
};

pub(super) struct Directory {
    pub state: Arc<RwLock<LobbyDirectory>>,
    pub refresh: Arc<Notify>,
    task: JoinHandle<()>,
}

impl Directory {
    pub fn start(runtime: &tokio::runtime::Runtime, identity: LocalDeviceInfo) -> Self {
        let state = Arc::new(RwLock::new(LobbyDirectory {
            message: "正在读取账号设备…".into(),
            refreshing: true,
            ..Default::default()
        }));
        let refresh = Arc::new(Notify::new());
        let snapshot = state.clone();
        let wake = refresh.clone();
        let task = runtime.spawn(async move {
            // connect_lobby wakes us only after the host is ready. Duplicate
            // launches that merely raise an existing window never fetch.
            wake.notified().await;
            let mut interval = tokio::time::interval(Duration::from_secs(15));
            interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
            loop {
                tokio::select! { _ = interval.tick() => {}, _ = wake.notified() => {} }
                update(&snapshot, identity.clone()).await;
            }
        });
        Self {
            state,
            refresh,
            task,
        }
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Deserialize)]
struct AccountDirectory {
    user: User,
    devices: Vec<Device>,
}

async fn load(identity: LocalDeviceInfo) -> Result<LobbyDirectory> {
    // Use the actual host's account service, including when attaching to a host
    // configured with a different account-server origin than the lobby CLI.
    let endpoint_id = identity.endpoint_id.clone();
    let reply = tokio::task::spawn_blocking(move || {
        let client = crate::ipc::Client::load(&identity.key_path, &identity.endpoint_id)?;
        client.request(
            &json!({
                "version": crate::device_api::VERSION,
                "id": "lobby-directory",
                "method": "device.directory",
                "params": {},
            })
            .to_string(),
        )
    })
    .await??;
    let reply: Value = serde_json::from_str(&reply)?;
    ensure!(
        reply["version"] == crate::device_api::VERSION && reply["id"] == "lobby-directory",
        "invalid Runtime API response"
    );
    if let Some(error) = reply.get("error") {
        return Ok(LobbyDirectory {
            message: match error["code"].as_str() {
                Some("not_authenticated") => {
                    "尚未登录或会话已失效，请先运行 adrt login，再刷新账号设备"
                }
                Some("busy") => "账号服务正在处理其他请求，请稍后刷新",
                Some("method_not_found") => "当前 host 不支持账号设备目录，请更新并重启 host",
                _ => "账号设备刷新失败，请检查 Runtime 的账号服务地址和网络后重试",
            }
            .into(),
            ..Default::default()
        });
    }
    let directory: AccountDirectory = serde_json::from_value(
        reply
            .get("result")
            .context("missing account directory")?
            .clone(),
    )?;
    let username = directory.user.username;
    let local_code = directory
        .devices
        .iter()
        .find(|device| device.endpoint_id == endpoint_id)
        .map(|device| format!("本机设备号 {}", device.device_code))
        .unwrap_or_else(|| "本机未绑定".into());
    let devices = directory
        .devices
        .iter()
        .map(|device| LobbyDevice {
            endpoint_id: device.endpoint_id.clone(),
            device_code: device.device_code.clone(),
            name: device.name.clone(),
            platform: device.platform.clone(),
            online: device.online,
        })
        .collect::<Vec<_>>();
    Ok(LobbyDirectory {
        message: format!(
            "账号 {username} · {local_code} · {} 台设备 · 每 15 秒刷新",
            devices.len()
        ),
        devices,
        refreshing: false,
    })
}

async fn update(state: &RwLock<LobbyDirectory>, identity: LocalDeviceInfo) {
    state.write().unwrap().refreshing = true;
    let directory = match tokio::time::timeout(Duration::from_secs(30), load(identity)).await {
        Ok(Ok(directory)) => directory,
        Ok(Err(_)) => LobbyDirectory {
            message: "无法读取 Runtime 账号设备，请检查 host 状态后重试".into(),
            ..Default::default()
        },
        Err(_) => LobbyDirectory {
            message: "账号设备刷新超时，请稍后重试".into(),
            ..Default::default()
        },
    };
    // Clear account metadata on errors instead of displaying a stale account's
    // devices after credentials are revoked or replaced. Local rc peers remain.
    *state.write().unwrap() = directory;
}

#[cfg(test)]
mod tests {
    use super::*;
    use aidesk_device::{
        AuthClient, ClientConfig, DeviceService, MemorySessionStore, Session, SessionStore,
    };
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        time::{SystemTime, UNIX_EPOCH},
    };

    #[tokio::test]
    async fn directory_uses_shared_session_pagination_and_clears_devices_on_revocation_or_logout()
    -> anyhow::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let origin = format!("http://{}", listener.local_addr()?);
        let user = json!({"id":"1","username":"alice","role":"user","status":"active","created_at":"2026-12-25T00:00:00Z"});
        let mut config = ClientConfig::new(origin);
        config.use_proxy_env = false;
        let client = AuthClient::new(config)?;
        let store = Arc::new(MemorySessionStore::default());
        let dir = tempfile::tempdir()?;
        let mut service = DeviceService::with_data_dir(client.clone(), store.clone(), dir.path());
        let identity = service.prepare_local_identity().await?;
        let device = |id: u8| {
            json!({
                "id":id.to_string(),"device_code":format!("{id:010}"),"endpoint_id":if id == 1 { identity.endpoint_id.clone() } else { format!("{id:02x}").repeat(32) },
                "name":format!("Device {id}"),"platform":"macos","runtime_version":"0.1.0",
                "created_at":"2026-12-25T00:00:00Z","bound_at":"2026-12-25T00:00:00Z","online":false,"last_seen_at":null
            })
        };
        let responses = vec![
            ("/api/v1/auth/me", "200 OK", user.to_string()),
            (
                "/api/v1/devices?limit=100",
                "200 OK",
                json!({"devices":[device(1)],"next_cursor":"1"}).to_string(),
            ),
            (
                "/api/v1/devices?limit=100&after_id=1",
                "200 OK",
                json!({"devices":[device(2)],"next_cursor":null}).to_string(),
            ),
            (
                "/api/v1/auth/me",
                "401 Unauthorized",
                json!({"error":{"code":"unauthorized"}}).to_string(),
            ),
        ];
        let server = std::thread::spawn(move || {
            for (expected, status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                assert_eq!(request.split_whitespace().nth(1), Some(expected));
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header == "\r\n" {
                        break;
                    }
                }
                write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let session: Session = serde_json::from_value(
            json!({"user":user,"access_token":"a".repeat(64),"expires_at":SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()+3600}),
        )?;
        store.save(client.server_origin(), &session)?;
        let api = Arc::new(crate::device_api::DeviceApi::new(service)?);
        let ipc = crate::ipc::Server::start(
            Arc::new(|_| anyhow::bail!("unexpected rc request")),
            &identity.key_path,
            identity.endpoint_id.clone(),
            api,
        )
        .await?;
        let state = RwLock::new(LobbyDirectory::default());
        update(&state, identity.clone()).await;
        assert_eq!(state.read().unwrap().devices.len(), 2);
        assert_eq!(state.read().unwrap().devices[0].device_code, "0000000001");
        assert!(state.read().unwrap().message.contains("alice"));
        assert!(
            state
                .read()
                .unwrap()
                .message
                .contains("本机设备号 0000000001")
        );
        update(&state, identity.clone()).await;
        assert!(state.read().unwrap().devices.is_empty());
        assert!(state.read().unwrap().message.contains("adrt login"));
        assert!(store.load(client.server_origin())?.is_none());
        // A missing shared session never queries the HTTP directory.
        update(&state, identity.clone()).await;
        assert!(state.read().unwrap().devices.is_empty());
        assert!(!state.read().unwrap().refreshing);
        // Unavailable hosts also clear the previously displayed account.
        ipc.stop().await;
        update(&state, identity).await;
        assert!(state.read().unwrap().devices.is_empty());
        assert!(state.read().unwrap().message.contains("host"));
        server.join().unwrap();
        Ok(())
    }
}
