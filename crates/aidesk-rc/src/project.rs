use crate::RcService;
use anyhow::{Result, ensure};
use std::{future::Future, sync::Arc, time::Duration};
use tokio::time::timeout;

const REQUEST: usize = 64 * 1024;
const RESPONSE: usize = 4 * 1024 * 1024;
const WAIT: Duration = Duration::from_secs(20);

impl RcService {
    pub fn is_account_peer(&self, peer: &str) -> bool {
        peer.parse().is_ok_and(|id| self.node.is_account_peer(&id))
    }

    /// One bounded request per authenticated connection. The host decides access.
    pub fn serve_projects<F, Fut>(&self, handler: F) -> Result<()>
    where
        F: Fn(String, Vec<u8>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Vec<u8>> + Send + 'static,
    {
        let handler = Arc::new(handler);
        self.node.set_application_handler(Arc::new(move |conn| {
            let handler = handler.clone();
            tokio::spawn(async move {
                let peer = conn.remote_id().to_string();
                let Ok(Ok((mut send, mut recv))) = timeout(WAIT, conn.accept_bi()).await else {
                    return;
                };
                let Ok(Ok(bytes)) = timeout(WAIT, recv.read_to_end(REQUEST)).await else {
                    return;
                };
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
