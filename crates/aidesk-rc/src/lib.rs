//! AIDesk's embedded remote-control node.

use anyhow::{Context, Result, ensure};
use remote_control::{Node, NodeOptions};
use std::{io::Read, path::PathBuf};
use zeroize::Zeroizing;

#[cfg(feature = "desktop")]
pub use embedded::{LobbyDevice, LobbyDirectory};
pub use remote_control::embedded;
#[cfg(feature = "desktop")]
pub use remote_control::embedded::desktop_bridge;
mod project;
pub use project::AiStream;
mod terminal;
#[cfg(all(feature = "desktop", target_os = "macos"))]
pub use remote_control::embedded::privacy_cover;
#[cfg(feature = "desktop")]
pub use remote_control::embedded::{audio_agent, host_process};
#[cfg(feature = "desktop")]
pub use terminal::EmbeddedView;
pub use terminal::{CopyOptions, ExecOptions, GuiRequest, ShellKind, ShotOptions};

/// Verified account membership, separate from persisted remote-control grants.
pub type AccountPeerSync = std::sync::Arc<dyn Fn(&[String]) -> Result<()> + Send + Sync>;

pub struct RcService {
    node: Node,
}

/// An existing node identity supplied by the owning application.
/// RcService neither creates identities nor knows about account services.
pub struct NodeIdentity {
    pub key_path: PathBuf,
    pub endpoint_id: String,
}

impl RcService {
    /// Starts with an identity already prepared by the owning application.
    pub async fn start(identity: &NodeIdentity) -> Result<Self> {
        Self::start_with_allowed(identity, &[]).await
    }

    /// Explicitly trusted endpoint IDs are persisted by rc as auto-accept devices.
    pub async fn start_with_allowed(identity: &NodeIdentity, allowed: &[String]) -> Result<Self> {
        let key_path = identity.key_path.clone();
        // Node can create missing keys; AIDesk must only use the prepared identity.
        let endpoint_id = tokio::task::spawn_blocking(move || {
            ensure!(
                std::fs::symlink_metadata(&key_path)?.file_type().is_file(),
                "node key must be a regular file"
            );
            let mut bytes = Zeroizing::new(Vec::with_capacity(33));
            std::fs::File::open(key_path)?
                .take(33)
                .read_to_end(&mut bytes)?;
            let key = Zeroizing::new(
                <[u8; 32]>::try_from(bytes.as_slice())
                    .context("node key must contain exactly 32 bytes")?,
            );
            Ok::<_, anyhow::Error>(rc_ident::SecretKey::from_bytes(&key).public().to_string())
        })
        .await
        .context("load node identity worker failed")??;
        ensure!(
            endpoint_id == identity.endpoint_id,
            "local device identity changed"
        );

        let mut options = NodeOptions::headless(identity.key_path.clone());
        options.allow = allowed
            .iter()
            .map(|id| id.parse())
            .collect::<Result<_, _>>()?;
        let node = Node::start(options).await.context("start AIDesk node")?;
        if node.id().to_string() != identity.endpoint_id {
            node.stop().await;
            anyhow::bail!("node identity does not match the local device identity");
        }
        Ok(Self { node })
    }

    /// Supplies node requests to the owning application's transport.
    pub fn request_handler(&self) -> embedded::NodeRequest {
        let node = self.node.clone();
        std::sync::Arc::new(move |request| Ok(node.request(request)))
    }

    pub fn account_peer_sync(&self) -> AccountPeerSync {
        let node = self.node.clone();
        std::sync::Arc::new(move |peers| {
            let peers = peers
                .iter()
                .map(|id| id.parse())
                .collect::<Result<Vec<_>, _>>()?;
            node.set_account_peers(&peers);
            Ok(())
        })
    }

    pub fn endpoint_id(&self) -> String {
        self.node.id().to_string()
    }

    pub fn is_closed(&self) -> bool {
        self.node.is_closed()
    }

    pub async fn stop(&self) {
        self.node.stop().await;
    }
}
