//! Runtime owns the local IPC transport and the node it serves.
use crate::device_api::DeviceApi;
use aidesk_rc::{NodeIdentity, RcService};
use anyhow::Result;
use std::sync::Arc;

pub struct Host {
    remote_projects: Arc<tokio::sync::RwLock<Option<Arc<crate::runtime_api::RuntimeApi>>>>,
    ai: Arc<crate::ai_service::AIService>,
    rc: Arc<RcService>,
    devices: Arc<DeviceApi>,
    ipc: crate::ipc::Server,
    heartbeat: crate::heartbeat::Heartbeat,
    peer_refresh: tokio::task::JoinHandle<()>,
}

impl Host {
    pub async fn start(service: aidesk_device::DeviceService, allowed: &[String]) -> Result<Self> {
        Self::start_with_projects(service, allowed, &[]).await
    }

    /// Explicit grants supplement account membership for this Host invocation.
    pub async fn start_with_projects(
        service: aidesk_device::DeviceService,
        allowed: &[String],
        project_peers: &[String],
    ) -> Result<Self> {
        Self::start_with_ai(service, allowed, project_peers, &[]).await
    }

    pub async fn start_with_ai(
        service: aidesk_device::DeviceService,
        allowed: &[String],
        project_peers: &[String],
        ai_peers: &[String],
    ) -> Result<Self> {
        let ai_peers = ai_peers
            .iter()
            .map(|p| {
                p.parse::<aidesk_rc::embedded::EndpointId>()
                    .map(|p| p.to_string())
            })
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        let peers = project_peers
            .iter()
            .map(|peer| {
                peer.parse::<aidesk_rc::embedded::EndpointId>()
                    .map(|p| p.to_string())
            })
            .collect::<Result<std::collections::HashSet<_>, _>>()?;
        anyhow::ensure!(
            ai_peers.is_subset(&peers),
            "--allow-ai also requires --allow-projects for the same endpoint"
        );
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
        let api = Arc::new(crate::runtime_api::RuntimeApi::new(devices.clone()));
        let ai = api.ai.clone();
        let remote_projects = Arc::new(tokio::sync::RwLock::new(Some(api.clone())));
        let incoming = remote_projects.clone();
        let node = Arc::downgrade(&rc);
        let stream_node = node.clone();
        let stream_api = Arc::downgrade(&api);
        let grants = ai_peers.clone();
        rc.serve_projects_with_ai(
            move |peer, bytes| {
                let member = node.upgrade().is_some_and(|rc| rc.is_account_peer(&peer));
                let incoming = incoming.clone();
                let allowed = member || peers.contains(&peer);
                let allow_ai = member || ai_peers.contains(&peer);
                async move {
                    let gate = incoming.read().await;
                    crate::project_api::receive(gate.as_ref(), allowed, allow_ai, peer, bytes).await
                }
            },
            move |peer, stream| {
                let api = stream_api.upgrade();
                let allowed = grants.contains(&peer);
                let node = stream_node.clone();
                async move {
                    if let Some(api) = api {
                        let identity = Some(Arc::from(peer.as_str()));
                        let auth = move || {
                            node.upgrade()
                                .is_some_and(|n| allowed || n.is_account_peer(&peer))
                        };
                        let _ = crate::ai_transport::serve(stream, api.ai.clone(), identity, auth)
                            .await;
                    }
                }
            },
        )?;
        devices.set_peer_sync(Some(rc.account_peer_sync()));
        let ipc = match crate::ipc::Server::start(
            rc.request_handler(),
            &node_identity.key_path,
            rc.endpoint_id(),
            api,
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
                tokio::select! {
                    _ = peers.peers_changed.notified() => {},
                    _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {},
                }
            }
        });
        Ok(Self {
            ai,
            remote_projects,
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
        self.ai.stop();
        self.peer_refresh.abort();
        // Let accepted remote writes finish before releasing the node identity lock.
        self.remote_projects.write().await.take();
        tokio::join!(self.ipc.stop(), self.heartbeat.stop(), self.ai.drain());
        self.devices.set_peer_sync(None);
        self.rc.stop().await;
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.ai.stop();
        self.peer_refresh.abort();
    }
}
