//! Desktop UI attached to a separately started Host.
mod directory;
mod projects;

use crate::RuntimeClient;
use aidesk_rc::embedded::{self, LobbyOptions};
use anyhow::Result;
use std::sync::Arc;

fn options(
    client: RuntimeClient,
    directory: &directory::Directory,
    runtime: &tokio::runtime::Runtime,
) -> LobbyOptions {
    let state = directory.state.clone();
    let refresh = directory.refresh.clone();
    let connected = refresh.clone();
    LobbyOptions {
        panel: Some(projects::panel(
            runtime.handle().clone(),
            client.clone(),
            state.clone(),
        )),
        key: client.identity().key_path.clone(),
        connect: Arc::new(move || {
            connected.notify_one();
            Ok(client.node_request())
        }),
        // The embedded lobby requires a shutdown hook. Only the host owns the node.
        shutdown: Arc::new(|| {}),
        directory: Some(Arc::new(move || state.read().unwrap().clone())),
        refresh_directory: Some(Arc::new(move || refresh.notify_one())),
    }
}

/// The native event loop runs on the main thread, outside Tokio.
pub fn run(runtime: &tokio::runtime::Runtime, client: RuntimeClient) -> Result<()> {
    let directory = directory::Directory::start(runtime, client.clone());
    embedded::lobby(options(client, &directory, runtime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Host;
    use aidesk_device::{AuthClient, ClientConfig, DeviceService, MemorySessionStore};
    use std::fs;

    #[test]
    fn closing_lobby_leaves_the_host_and_heartbeat_running() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let dir = tempfile::tempdir()?;
        fs::write(
            dir.path().join("settings.txt"),
            "public_relays=0\nlan_visible=0\n",
        )?;
        let mut config = ClientConfig::new("http://127.0.0.1:9");
        config.use_proxy_env = false;
        let service = runtime.block_on(DeviceService::with_data_dir(
            AuthClient::new(config)?,
            Arc::new(MemorySessionStore::default()),
            dir.path(),
        ))?;
        let host = runtime.block_on(Host::start(service, &[]))?;
        let descriptor = dir.path().join("node-ipc.json");
        let before = fs::read(&descriptor)?;
        {
            let client = runtime.block_on(RuntimeClient::connect(Some(dir.path())))?;
            let directory = directory::Directory::start(&runtime, client.clone());
            let lobby = options(client, &directory, &runtime);
            let request = (lobby.connect)()?;
            embedded::check_node(&request)?;
            assert!(request("peek")?.contains(&host.endpoint_id()));
            (lobby.shutdown)();
            (lobby.shutdown)();
        }
        assert_eq!(before, fs::read(&descriptor)?);
        let client = runtime.block_on(RuntimeClient::connect(Some(dir.path())))?;
        assert_ne!(
            runtime.block_on(client.heartbeat_status())?.state,
            "stopped"
        );
        runtime.block_on(host.stop());
        assert!(!descriptor.exists());
        Ok(())
    }
}
