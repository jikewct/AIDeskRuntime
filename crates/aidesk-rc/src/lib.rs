//! AIDesk's embedded remote-control node.

use aidesk_device::{DeviceIdentity, LocalDeviceInfo};
use anyhow::{Context, Result, ensure};
use remote_control::{Node, NodeOptions};

mod ipc;
#[cfg(feature = "desktop")]
mod lobby;
#[cfg(feature = "desktop")]
pub use lobby::{Lobby, LobbyDevice, LobbyDirectory};
mod terminal;
#[cfg(all(feature = "desktop", target_os = "macos"))]
pub use remote_control::embedded::privacy_cover;
#[cfg(feature = "desktop")]
pub use remote_control::embedded::{audio_agent, host_process};
#[cfg(feature = "desktop")]
pub use terminal::EmbeddedView;
pub use terminal::{CommandClient, CopyOptions, ExecOptions, GuiRequest, ShellKind, ShotOptions};

#[cfg(test)]
mod terminal_tests;

pub struct RcService {
    node: Node,
    ipc: ipc::Server,
}

impl RcService {
    /// Starts with an identity already prepared by DeviceService.
    pub async fn start(identity: &LocalDeviceInfo) -> Result<Self> {
        Self::start_with_allowed(identity, &[]).await
    }

    /// Explicitly trusted endpoint IDs are persisted by rc as auto-accept devices.
    pub async fn start_with_allowed(
        identity: &LocalDeviceInfo,
        allowed: &[String],
    ) -> Result<Self> {
        let key_path = identity.key_path.clone();
        // Node can create missing keys; AIDesk must only use the prepared identity.
        let endpoint_id = tokio::task::spawn_blocking(move || {
            DeviceIdentity::load(key_path).map(|key| key.endpoint_id())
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
        let ipc = match ipc::Server::start(node.clone(), &identity.key_path).await {
            Ok(ipc) => ipc,
            Err(error) => {
                node.stop().await;
                return Err(error.context("start AIDesk local IPC"));
            }
        };
        Ok(Self { node, ipc })
    }

    pub fn endpoint_id(&self) -> String {
        self.node.id().to_string()
    }

    pub fn is_closed(&self) -> bool {
        self.node.is_closed()
    }

    pub async fn stop(&self) {
        self.ipc.stop();
        self.node.stop().await;
    }
}
