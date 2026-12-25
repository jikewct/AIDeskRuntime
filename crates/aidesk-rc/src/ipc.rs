use anyhow::{Context, Result, ensure};
use remote_control::Node;
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::Path,
    sync::Mutex,
    time::Duration,
};
use tempfile::TempPath;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

const FILE: &str = "node-ipc.json";
const LIMIT: usize = 4 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
pub(crate) struct Client {
    address: SocketAddr,
    token: [u8; 32],
    endpoint_id: String,
}

pub(crate) struct Server(Mutex<Option<(JoinHandle<()>, TempPath)>>);

impl Server {
    pub(crate) async fn start(node: Node, key: &Path) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let mut token = [0; 32];
        getrandom::fill(&mut token).context("generate local IPC token")?;
        let client = Client {
            address: listener.local_addr()?,
            token,
            endpoint_id: node.id().to_string(),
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
        let worker = tokio::spawn(async move {
            loop {
                let (mut stream, _) = match listener.accept().await {
                    Ok(connection) => connection,
                    Err(error) => {
                        eprintln!("AIDesk local IPC accept failed: {error}");
                        break;
                    }
                };
                let node = node.clone();
                tokio::spawn(async move {
                    // Invalid or timed-out clients are disconnected without logging untrusted requests.
                    let _ = tokio::time::timeout(WAIT, async {
                        let mut supplied = [0; 32];
                        stream.read_exact(&mut supplied).await?;
                        ensure!(supplied == token, "invalid local IPC token");
                        let len = stream.read_u32().await? as usize;
                        ensure!(len <= 64 * 1024, "local IPC request too large");
                        let mut bytes = vec![0; len];
                        stream.read_exact(&mut bytes).await?;
                        let request = String::from_utf8(bytes)?;
                        // Only authenticated session clients use this endpoint.
                        ensure!(
                            matches!(
                                request.split('\t').next(),
                                Some(
                                    "peek"
                                        | "dial"
                                        | "proof"
                                        | "term-proxy"
                                        | "version"
                                        | "dial-live-wan"
                                        | "dial-live-direct"
                                        | "direct-seen"
                                )
                            ),
                            "unsupported local IPC request"
                        );
                        let reply =
                            tokio::task::spawn_blocking(move || node.request(&request)).await?;
                        ensure!(reply.len() <= LIMIT, "local IPC reply too large");
                        stream.write_u32(reply.len() as u32).await?;
                        stream.write_all(reply.as_bytes()).await?;
                        Ok::<_, anyhow::Error>(())
                    })
                    .await;
                });
            }
        });
        Ok(Self(Mutex::new(Some((worker, path)))))
    }

    pub(crate) fn stop(&self) {
        if let Some((worker, path)) = self.0.lock().unwrap().take() {
            worker.abort();
            if let Err(error) = path.close() {
                eprintln!("AIDesk local IPC cleanup failed: {error}");
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Client {
    pub(crate) fn load(key: &Path, endpoint_id: &str) -> Result<Self> {
        let file = std::fs::File::open(key.with_file_name(FILE))
            .context("AIDesk host is not running; run adrt host with the same data directory")?;
        let client: Self = serde_json::from_reader(file.take(4096))?;
        ensure!(
            client.address.ip().is_loopback() && client.endpoint_id == endpoint_id,
            "local IPC identity mismatch"
        );
        Ok(client)
    }

    pub(crate) fn request(&self, request: &str) -> Result<String> {
        ensure!(request.len() <= 64 * 1024, "local IPC request too large");
        let mut stream = TcpStream::connect_timeout(&self.address, WAIT)
            .context("cannot contact AIDesk host; run adrt host with the same data directory")?;
        stream.set_read_timeout(Some(WAIT))?;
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
