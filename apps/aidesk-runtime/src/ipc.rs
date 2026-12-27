#[cfg(test)]
use crate::device_api::DeviceApi;
use crate::runtime_api::RuntimeApi;
use aidesk_rc::embedded::NodeRequest;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};
use tempfile::TempPath;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::{oneshot, watch},
    task::{JoinHandle, JoinSet},
};

const FILE: &str = "node-ipc.json";
pub(crate) const LIMIT: usize = 4 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Client {
    address: SocketAddr,
    token: [u8; 32],
    endpoint_id: String,
}

pub(crate) struct Server(Mutex<Option<ListenerState>>);

struct ListenerState {
    shutdown: oneshot::Sender<()>,
    worker: JoinHandle<()>,
    path: TempPath,
}

impl Server {
    pub(crate) async fn start(
        request: NodeRequest,
        key: &Path,
        endpoint_id: String,
        api: Arc<RuntimeApi>,
    ) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut token = [0; 32];
        getrandom::fill(&mut token).context("generate local IPC token")?;
        let client = Client {
            address: listener.local_addr()?,
            token,
            endpoint_id,
        };
        let path = key.with_file_name(FILE);
        let path = tokio::task::spawn_blocking(move || -> Result<TempPath> {
            let mut file =
                tempfile::NamedTempFile::new_in(path.parent().context("missing data directory")?)?;
            serde_json::to_writer(&mut file, &client)?;
            file.into_temp_path()
                .persist(&path)
                .map_err(|error| error.error)?;
            Ok(TempPath::try_from_path(path)?)
        })
        .await??;
        let (shutdown, mut stopped) = oneshot::channel();
        let worker = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            let (closing, _) = watch::channel(false);
            loop {
                let accepted = tokio::select! {
                    _ = &mut stopped => break,
                    _ = connections.join_next(), if !connections.is_empty() => continue,
                    result = listener.accept() => result,
                };
                let (mut stream, _) = match accepted {
                    Ok(connection) => connection,
                    Err(error) => {
                        eprintln!("AIDesk local IPC accept failed: {error}");
                        break;
                    }
                };
                let handler = request.clone();
                let api = api.clone();
                let mut closed = closing.subscribe();
                connections.spawn(async move {
                    // Authenticate and bound the input before allowing a longer
                    // lobby snapshot wait. Invalid clients receive no reply.
                    let read_request = tokio::time::timeout(WAIT, async {
                        let mut supplied = [0; 32];
                        stream.read_exact(&mut supplied).await?;
                        ensure!(supplied == token, "invalid local IPC token");
                        let len = stream.read_u32().await? as usize;
                        ensure!(len <= 64 * 1024, "local IPC request too large");
                        let mut bytes = vec![0; len];
                        stream.read_exact(&mut bytes).await?;
                        let request = String::from_utf8(bytes)?;
                        ensure!(
                            is_json_request(&request) || request_allowed(&request),
                            "unsupported local IPC request"
                        );
                        Ok::<_, anyhow::Error>(request)
                    });
                    let request = tokio::select! {
                        _ = closed.changed() => return,
                        request = read_request => request,
                    };
                    let Ok(Ok(request)) = request else { return };
                    if is_json_request(&request) {
                        if let Ok(frame) = serde_json::from_str::<serde_json::Value>(&request)
                            && frame["method"] == "ai.connect"
                        {
                            tokio::select! {
                                _=closed.changed()=>{},
                                _=crate::ai_transport::accept(stream,api,frame)=>{},
                            }
                            return;
                        }
                        // HTTP calls have their own deadlines. Do not cancel
                        // an accepted login/logout/write halfway through on a
                        // transport timeout or when stopping the listener.
                        let reply = api.request(&request).await;
                        let _ = tokio::time::timeout(WAIT, async {
                            ensure!(reply.len() <= LIMIT, "local IPC reply too large");
                            stream.write_u32(reply.len() as u32).await?;
                            stream.write_all(reply.as_bytes()).await?;
                            Ok::<_, anyhow::Error>(())
                        })
                        .await;
                        return;
                    }
                    let reply = tokio::time::timeout(request_wait(&request), async {
                        let reply =
                            tokio::task::spawn_blocking(move || handler(&request)).await??;
                        ensure!(reply.len() <= LIMIT, "local IPC reply too large");
                        stream.write_u32(reply.len() as u32).await?;
                        stream.write_all(reply.as_bytes()).await?;
                        Ok::<_, anyhow::Error>(())
                    });
                    tokio::select! {
                        _ = closed.changed() => {},
                        _ = reply => {},
                    }
                });
            }
            drop(listener);
            let _ = closing.send(true);
            while connections.join_next().await.is_some() {}
        });
        Ok(Self(Mutex::new(Some(ListenerState {
            shutdown,
            worker,
            path,
        }))))
    }

    pub(crate) async fn stop(&self) {
        let state = self.0.lock().unwrap().take();
        if let Some(ListenerState {
            shutdown,
            worker,
            path,
        }) = state
        {
            let _ = shutdown.send(());
            let _ = worker.await;
            if let Err(error) = path.close() {
                eprintln!("AIDesk local IPC cleanup failed: {error}");
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(ListenerState { shutdown, .. }) = self.0.lock().unwrap().take() {
            let _ = shutdown.send(());
        }
    }
}

impl Client {
    #[cfg(test)]
    pub(crate) fn load(key: &Path, endpoint_id: &str) -> Result<Self> {
        let client = Self::discover(key)?;
        ensure!(
            client.endpoint_id == endpoint_id,
            "local IPC identity mismatch"
        );
        Ok(client)
    }

    /// Discover an existing Host without opening or creating its private key.
    pub(crate) fn discover(key: &Path) -> Result<Self> {
        let file = std::fs::File::open(key.with_file_name(FILE))
            .context("AIDesk host is not running; run adrt host with the same data directory")?;
        let client: Self = serde_json::from_reader(file.take(4096))?;
        ensure!(
            client.address.ip().is_loopback()
                && client.endpoint_id.len() == 64
                && client.endpoint_id.bytes().all(|b| b.is_ascii_hexdigit()),
            "local IPC identity mismatch"
        );
        Ok(client)
    }

    pub(crate) fn endpoint_id(&self) -> &str {
        &self.endpoint_id
    }

    pub(crate) async fn stream(&self) -> Result<tokio::net::TcpStream> {
        let mut stream = tokio::net::TcpStream::connect(self.address).await?;
        stream.set_nodelay(true)?;
        stream.write_all(&self.token).await?;
        Ok(stream)
    }
    pub(crate) fn request(&self, request: &str) -> Result<String> {
        ensure!(request.len() <= 64 * 1024, "local IPC request too large");
        let mut stream = TcpStream::connect_timeout(&self.address, WAIT)
            .context("cannot contact AIDesk host; run adrt host with the same data directory")?;
        stream.set_read_timeout(Some(request_wait(request)))?;
        stream.set_write_timeout(Some(WAIT))?;
        stream.write_all(&self.token)?;
        stream.write_all(&(request.len() as u32).to_be_bytes())?;
        stream.write_all(request.as_bytes())?;
        let mut size = [0; 4];
        stream.read_exact(&mut size)?;
        let size = u32::from_be_bytes(size) as usize;
        ensure!(size <= LIMIT, "local IPC reply too large");
        let mut reply = vec![0; size];
        stream.read_exact(&mut reply)?;
        Ok(String::from_utf8(reply)?)
    }
}

// The lobby uses the same owner-authenticated channel as the CLI. Do not
// forward rc service, updater, plugin or driver management requests.
fn request_allowed(request: &str) -> bool {
    let mut fields = request.split('\t');
    match fields.next().unwrap_or("") {
        "set" => matches!(
            fields.next(),
            Some("public" | "host-only" | "hide-trans-tip" | "ai-admin")
        ),
        "peek" | "snapshot" | "wait-snapshot" | "lobby-closed" | "ipc-version" | "version"
        | "dial" | "proof" | "dial-proof" | "term-proxy" | "dial-live-wan" | "dial-live-direct"
        | "direct-seen" | "file-action" | "file-text" | "set-file-save-dir"
        | "disconnect-files" | "code" | "batch-code" | "batch-code-reuse" | "batch-revoke"
        | "revoke" | "paste" | "rename" | "set-group" | "rename-group" | "reorder-groups"
        | "remove" | "revoke-device" | "auto" | "remember" | "agree" | "refuse"
        | "cancel-remember" | "retry" | "clear-addrs" | "hotkeys" | "set-hotkeys" | "set-name"
        | "set-language" | "set-theme" | "set-theme-axes" | "relay-probe" | "relay-claim"
        | "relay-use" | "relay-no-primary" | "relay-remove" | "disconnect" | "dismiss"
        | "unsuggest" => true,
        _ => false,
    }
}

fn request_wait(request: &str) -> Duration {
    if is_json_request(request) {
        Duration::from_secs(60)
    } else {
        aidesk_rc::embedded::request_timeout(request, WAIT)
    }
}

fn is_json_request(request: &str) -> bool {
    request.trim_start().starts_with('{')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn runtime_transport_authenticates_without_a_node_and_cleans_up() -> Result<()> {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let dir = tempfile::tempdir()?;
        let key = dir.path().join("device.key");
        let client =
            aidesk_device::AuthClient::new(aidesk_device::ClientConfig::new("http://127.0.0.1:9"))?;
        let service = aidesk_device::DeviceService::with_data_dir(
            client,
            Arc::new(aidesk_device::MemorySessionStore::default()),
            dir.path(),
        )
        .await?;
        let identity = service.local_device_info();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let server = Server::start(
            Arc::new(move |request| {
                count.fetch_add(1, Ordering::SeqCst);
                Ok(format!("ok\t{request}"))
            }),
            &key,
            identity.endpoint_id.clone(),
            Arc::new(RuntimeApi::new(Arc::new(DeviceApi::new(service)))),
        )
        .await?;
        assert!(Client::load(&key, "other-identity").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(key.with_file_name(FILE))?
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut client = Client::load(&key, &identity.endpoint_id)?;
            assert_eq!(client.request("peek")?, "ok\tpeek");
            let info = r#"{"version":1,"id":"info","method":"runtime.info"}"#;
            let reply: serde_json::Value = serde_json::from_str(&client.request(info)?)?;
            assert_eq!(reply["result"]["api_version"], 1);
            assert!(client.request("prepare-update").is_err());
            client.token[0] ^= 1;
            assert!(client.request("peek").is_err());
            assert!(client.request(info).is_err());
            Ok(())
        })
        .await??;
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        server.stop().await;
        server.stop().await;
        assert!(!dir.path().join(FILE).exists());
        Ok(())
    }

    #[test]
    fn lobby_requests_allow_ui_operations_but_not_rc_lifecycle_management() {
        for line in [
            "snapshot\t42-0\tfile-text",
            "ipc-version",
            "paste\trc1-test",
            "set\tpublic\t0",
            "set-name\tWorkstation",
        ] {
            assert!(request_allowed(line), "{line}");
        }
        for line in [
            "prepare-update",
            "admin-trigger-update\tpeer",
            "easytier-install",
            "vdisplay-add\t1920\t1080",
            "set\tboot\t1",
            "set\tlan\t1",
            "set\tlock\t1",
        ] {
            assert!(!request_allowed(line), "{line}");
        }
        assert!(request_wait("wait-snapshot\t1\t42-0\tfile-text\ttray") > Duration::from_secs(30));
        assert_eq!(request_wait("peek"), WAIT);
        assert_eq!(request_wait("code"), Duration::from_secs(60));
        assert_eq!(request_wait("relay-claim\tcode"), Duration::from_secs(60));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn stopping_does_not_wait_for_a_legacy_lobby_long_poll() -> Result<()> {
        use std::sync::Condvar;
        let dir = tempfile::tempdir()?;
        let client =
            aidesk_device::AuthClient::new(aidesk_device::ClientConfig::new("http://127.0.0.1:9"))?;
        let service = aidesk_device::DeviceService::with_data_dir(
            client,
            Arc::new(aidesk_device::MemorySessionStore::default()),
            dir.path(),
        )
        .await?;
        let identity = service.local_device_info();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let wait_gate = gate.clone();
        let entered = Arc::new(tokio::sync::Notify::new());
        let signal = entered.clone();
        let server = Server::start(
            Arc::new(move |_| {
                signal.notify_one();
                let (lock, condition) = &*wait_gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = condition.wait(released).unwrap();
                }
                Ok("ok\t".into())
            }),
            &identity.key_path,
            identity.endpoint_id.clone(),
            Arc::new(RuntimeApi::new(Arc::new(DeviceApi::new(service)))),
        )
        .await?;
        let request = tokio::task::spawn_blocking(move || {
            Client::load(&identity.key_path, &identity.endpoint_id)?
                .request("wait-snapshot\t1\t42-0\tfile-text\ttray")
        });
        let started = tokio::time::timeout(Duration::from_secs(2), entered.notified()).await;
        let stopped = tokio::time::timeout(Duration::from_secs(2), server.stop()).await;
        *gate.0.lock().unwrap() = true;
        gate.1.notify_one();
        started?;
        stopped?;
        assert!(request.await?.is_err());
        Ok(())
    }
}
