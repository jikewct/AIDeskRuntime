use crate::{RemoteError, RuntimeClient};
use aidesk_rc::{LobbyDevice, LobbyDirectory};
use anyhow::Result;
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
    pub fn start(runtime: &tokio::runtime::Runtime, client: RuntimeClient) -> Self {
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
                update(&snapshot, &client).await;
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

async fn load(state: &RwLock<LobbyDirectory>, client: &RuntimeClient) -> Result<LobbyDirectory> {
    let endpoint_id = &client.identity().endpoint_id;
    // Publish the local identity before waiting on the account server.
    let status = client.status().await?;
    let local_code = status.device_code;
    {
        let mut snapshot = state.write().unwrap();
        snapshot.local_device_code.clone_from(&local_code);
        snapshot.signed_out = status.user.is_none();
    }
    let result = client.directory().await;
    let local_device_code = local_code.or_else(|| {
        result
            .as_ref()
            .ok()?
            .devices
            .iter()
            .find(|device| &device.endpoint_id == endpoint_id)
            .map(|device| device.device_code.clone())
    });
    let local_status = local_device_code
        .as_ref()
        .map(|code| format!("本机设备号 {code}"))
        .unwrap_or_else(|| match status.heartbeat.state.as_str() {
            "retrying" | "error" => "暂时无法获取本机设备号，正在重试连接服务器".into(),
            _ => "正在获取本机设备号…".into(),
        });
    let directory = match result {
        Ok(value) => value,
        Err(error) => {
            let Some(remote) = error.downcast_ref::<RemoteError>() else {
                return Err(error);
            };
            return Ok(LobbyDirectory {
                local_device_code,
                signed_out: remote.code == "not_authenticated" || status.user.is_none(),
                message: format!(
                    "{local_status} · {}",
                    match remote.code.as_str() {
                        "not_authenticated" => {
                            "尚未登录账号，可运行 adrt login 绑定和管理账号设备"
                        }
                        "busy" => "账号服务正在处理其他请求，请稍后刷新",
                        "method_not_found" => "当前 host 不支持账号设备目录，请更新并重启 host",
                        _ => "账号设备刷新失败，请检查 Runtime 的账号服务地址和网络后重试",
                    }
                ),
                ..Default::default()
            });
        }
    };
    let username = directory.user.username;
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
        local_device_code,
        signed_out: false,
        message: format!(
            "账号 {username} · {local_status} · {} 台设备 · 每 15 秒刷新",
            devices.len()
        ),
        devices,
        refreshing: false,
    })
}

async fn update(state: &RwLock<LobbyDirectory>, client: &RuntimeClient) {
    state.write().unwrap().refreshing = true;
    let result = tokio::time::timeout(Duration::from_secs(30), load(state, client)).await;
    let mut snapshot = state.write().unwrap();
    match result {
        Ok(Ok(directory)) => *snapshot = directory,
        failure => {
            // Discard stale account metadata, keeping the independently obtained local code.
            snapshot.devices.clear();
            snapshot.refreshing = false;
            snapshot.message = if failure.is_err() {
                "账号设备刷新超时，请稍后重试".into()
            } else {
                "无法读取 Runtime 账号设备，请检查 host 状态后重试".into()
            };
        }
    }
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
        let service =
            DeviceService::with_data_dir(client.clone(), store.clone(), dir.path()).await?;
        let identity = service.local_device_info();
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
                "/api/v1/devices?limit=100",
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
        let api = Arc::new(crate::device_api::DeviceApi::new(service));
        let ipc = crate::ipc::Server::start(
            Arc::new(|_| anyhow::bail!("unexpected rc request")),
            &identity.key_path,
            identity.endpoint_id.clone(),
            Arc::new(crate::runtime_api::RuntimeApi::new(api.clone())),
        )
        .await?;
        let state = RwLock::new(LobbyDirectory::default());
        api.set_heartbeat_status(crate::heartbeat::Status {
            state: "online".into(),
            device_code: Some("0000000001".into()),
            ..Default::default()
        });
        let host = RuntimeClient::connect(Some(dir.path())).await?;
        update(&state, &host).await;
        assert!(!state.read().unwrap().signed_out);
        assert_eq!(
            state.read().unwrap().local_device_code.as_deref(),
            Some("0000000001")
        );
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
        update(&state, &host).await;
        assert!(state.read().unwrap().devices.is_empty());
        assert!(state.read().unwrap().signed_out);
        assert_eq!(
            state.read().unwrap().local_device_code.as_deref(),
            Some("0000000001")
        );
        assert!(state.read().unwrap().message.contains("adrt login"));
        assert!(
            state
                .read()
                .unwrap()
                .message
                .contains("本机设备号 0000000001")
        );
        assert!(store.load(client.server_origin())?.is_none());
        // A missing shared session never queries the HTTP directory.
        update(&state, &host).await;
        assert!(state.read().unwrap().devices.is_empty());
        assert!(state.read().unwrap().signed_out);
        assert_eq!(
            state.read().unwrap().local_device_code.as_deref(),
            Some("0000000001")
        );
        assert!(!state.read().unwrap().refreshing);
        // Unavailable hosts also clear the previously displayed account.
        ipc.stop().await;
        update(&state, &host).await;
        assert!(state.read().unwrap().devices.is_empty());
        assert!(state.read().unwrap().message.contains("host"));
        server.join().unwrap();
        Ok(())
    }
}
