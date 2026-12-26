//! Runtime owns the local IPC transport and the node it serves.
use crate::device_api::DeviceApi;
use aidesk_rc::{NodeIdentity, RcService};
use anyhow::Result;
use std::sync::Arc;

pub(crate) struct Host {
    rc: RcService,
    devices: Arc<DeviceApi>,
    ipc: crate::ipc::Server,
    heartbeat: crate::heartbeat::Heartbeat,
    peer_refresh: tokio::task::JoinHandle<()>,
}

impl Host {
    #[cfg(any(test, feature = "desktop"))]
    pub(crate) async fn start(devices: Arc<DeviceApi>) -> Result<Self> {
        Self::start_with_allowed(devices, &[]).await
    }

    pub(crate) async fn start_with_allowed(
        devices: Arc<DeviceApi>,
        allowed: &[String],
    ) -> Result<Self> {
        // Acquire the node identity lock before publishing the descriptor, so a
        // duplicate launch cannot overwrite another host's live IPC endpoint.
        let identity = devices.identity();
        let node_identity = NodeIdentity {
            key_path: identity.key_path.clone(),
            endpoint_id: identity.endpoint_id.clone(),
        };
        let rc = RcService::start_with_allowed(&node_identity, allowed).await?;
        let ipc = match crate::ipc::Server::start(
            rc.request_handler(),
            &identity.key_path,
            rc.endpoint_id(),
            devices.clone(),
        )
        .await
        {
            Ok(ipc) => ipc,
            Err(error) => {
                rc.stop().await;
                return Err(error.context("start AIDesk local IPC"));
            }
        };
        devices.set_peer_sync(Some(rc.account_peer_sync()));
        let heartbeat = crate::heartbeat::Heartbeat::start(devices.clone());
        let peers = devices.clone();
        let peer_refresh = tokio::spawn(async move {
            loop {
                peers.refresh_account_peers().await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            }
        });
        Ok(Self {
            peer_refresh,
            rc,
            devices,
            ipc,
            heartbeat,
        })
    }

    pub(crate) fn endpoint_id(&self) -> String {
        self.rc.endpoint_id()
    }

    #[cfg(all(test, feature = "desktop"))]
    pub(crate) fn is_closed(&self) -> bool {
        self.rc.is_closed()
    }

    pub(crate) async fn stop(&self) {
        self.peer_refresh.abort();
        self.heartbeat.stop().await;
        self.devices.set_peer_sync(None);
        self.ipc.stop().await;
        self.rc.stop().await;
    }

    #[cfg(test)]
    pub(crate) fn request(&self, line: &str) -> String {
        (self.rc.request_handler())(line).expect("node request")
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod tests;

impl Drop for Host {
    fn drop(&mut self) {
        self.peer_refresh.abort();
    }
}
