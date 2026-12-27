use crate::RcService;
use anyhow::{Result, ensure};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};
pub trait AiIo: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AiIo for T {}
pub type AiStream = Box<dyn AiIo>;
// Legacy payloads are JSON. A leading NUL selects the framed AI protocol.
const STREAM: u8 = 0;

const REQUEST: usize = 64 * 1024;
const RESPONSE: usize = 4 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(20);

impl RcService {
    pub fn is_account_peer(&self, peer: &str) -> bool {
        peer.parse().is_ok_and(|id| self.node.is_account_peer(&id))
    }

    pub async fn open_ai_stream(&self, target: &str) -> Result<AiStream> {
        timeout(WAIT, async {
            let conn = self.node.dial_application(target.parse()?).await?;
            let (mut send, recv) = conn.open_bi().await?;
            send.write_all(&[STREAM]).await?;
            Ok(Box::new(tokio::io::join(recv, send)) as AiStream)
        })
        .await?
    }
    pub fn serve_projects<F, Fut>(&self, handler: F) -> Result<()>
    where
        F: Fn(String, Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Vec<u8>> + Send + 'static,
    {
        self.serve_projects_with_ai(handler, |_, _| async {})
    }

    /// One legacy request or a persistent AI stream per authenticated connection.
    pub fn serve_projects_with_ai<F, Fut, S, SF>(&self, handler: F, stream: S) -> Result<()>
    where
        S: Fn(String, AiStream) -> SF + Send + Sync + 'static,
        SF: Future<Output = ()> + Send + 'static,
        F: Fn(String, Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Vec<u8>> + Send + 'static,
    {
        let handler = Arc::new(handler);
        let stream = Arc::new(stream);
        self.node.set_application_handler(Arc::new(move |conn| {
            let handler = handler.clone();
            let stream = stream.clone();
            tokio::spawn(async move {
                let peer = conn.remote_id().to_string();
                let Ok(Ok((mut send, mut recv))) = timeout(WAIT, conn.accept_bi()).await else {
                    return;
                };
                let mut prefix = [0u8; 1];
                let Ok(Ok(_)) = timeout(WAIT, recv.read_exact(&mut prefix)).await else {
                    return;
                };
                if prefix[0] == STREAM {
                    stream(peer, Box::new(tokio::io::join(recv, send))).await;
                    return;
                }
                let Ok(Ok(mut bytes)) = timeout(WAIT, recv.read_to_end(REQUEST - 1)).await else {
                    return;
                };
                bytes.insert(0, prefix[0]);
                let response = handler(peer, bytes).await;
                if response.len() > RESPONSE {
                    return;
                }
                let _ = timeout(WAIT, async {
                    send.write_all(&response).await?;
                    send.finish()?;
                    let _ = send.stopped().await;
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            });
        }))
    }

    pub async fn request_project(&self, target: &str, bytes: &[u8]) -> Result<Vec<u8>> {
        ensure!(bytes.len() <= REQUEST, "project request too large");
        timeout(Duration::from_secs(35), async {
            let conn = self.node.dial_application(target.parse()?).await?;
            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(bytes).await?;
            send.finish()?;
            Ok(recv.read_to_end(RESPONSE).await?)
        })
        .await?
    }
}
