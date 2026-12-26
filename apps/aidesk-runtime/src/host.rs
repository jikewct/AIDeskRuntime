//! Runtime owns the local IPC transport and the node it serves.
use crate::device_api::DeviceApi;
use aidesk_rc::{NodeIdentity, RcService};
use anyhow::Result;
use std::sync::Arc;

pub struct Host {
    rc: Arc<RcService>,
    devices: Arc<DeviceApi>,
    ipc: crate::ipc::Server,
    heartbeat: crate::heartbeat::Heartbeat,
    peer_refresh: tokio::task::JoinHandle<()>,
}

impl Host {
    pub async fn start(service: aidesk_device::DeviceService, allowed: &[String]) -> Result<Self> {
        let mut devices = DeviceApi::new(service);
        // Acquire the node identity lock before publishing the descriptor, so a
        // duplicate launch cannot overwrite another host's live IPC endpoint.
        let identity = devices.identity();
        let node_identity = NodeIdentity {
            key_path: identity.key_path.clone(),
            endpoint_id: identity.endpoint_id.clone(),
        };
        let rc = Arc::new(RcService::start_with_allowed(&node_identity, allowed).await?);
        devices.node = Arc::downgrade(&rc);
        let devices = Arc::new(devices);
        devices.set_peer_sync(Some(rc.account_peer_sync()));
        let ipc = match crate::ipc::Server::start(
            rc.request_handler(),
            &node_identity.key_path,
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

    pub fn endpoint_id(&self) -> String {
        self.rc.endpoint_id()
    }

    /// Wait for an authenticated local shutdown request.
    pub async fn stop_requested(&self) {
        self.devices.stop_requested.notified().await;
    }

    pub async fn stop(self) {
        self.peer_refresh.abort();
        tokio::join!(self.ipc.stop(), self.heartbeat.stop());
        self.devices.set_peer_sync(None);
        self.rc.stop().await;
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.peer_refresh.abort();
    }
}
