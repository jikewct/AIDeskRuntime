use crate::device_api::DeviceApi;
use crate::{host::Host, ipc};
use aidesk_device::LocalDeviceInfo;
use aidesk_rc::LobbyDirectory;
use aidesk_rc::embedded::{self, LobbyOptions, NodeRequest};
use anyhow::{Context, Result};
use std::sync::{Arc, Mutex};

/// Bridges the rc lobby to AIDesk's identity and authenticated local IPC.
/// Construction does not acquire the node: duplicate lobby launches must only
/// raise the existing window, even if that window owns the node.
pub struct Lobby {
    runtime: Arc<tokio::runtime::Runtime>,
    identity: LocalDeviceInfo,
    devices: Option<Arc<DeviceApi>>,
    owned: Mutex<Option<Host>>,
    directory: Option<Arc<dyn Fn() -> LobbyDirectory + Send + Sync>>,
    refresh_directory: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Lobby {
    pub fn new(runtime: Arc<tokio::runtime::Runtime>, devices: Arc<DeviceApi>) -> Self {
        Self {
            runtime,
            identity: devices.identity().clone(),
            devices: Some(devices),
            owned: Mutex::new(None),
            directory: None,
            refresh_directory: None,
        }
    }

    /// Attaching never creates another account service or owns the existing Host.
    pub fn attached(runtime: Arc<tokio::runtime::Runtime>, identity: LocalDeviceInfo) -> Self {
        Self {
            runtime,
            identity,
            devices: None,
            owned: Mutex::new(None),
            directory: None,
            refresh_directory: None,
        }
    }

    pub fn identity(&self) -> &LocalDeviceInfo {
        &self.identity
    }

    pub fn with_directory(
        mut self,
        directory: Arc<dyn Fn() -> LobbyDirectory + Send + Sync>,
        refresh: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        self.directory = Some(directory);
        self.refresh_directory = Some(refresh);
        self
    }

    fn client(&self) -> Result<NodeRequest> {
        let client = ipc::Client::load(&self.identity.key_path, &self.identity.endpoint_id)?;
        let request: NodeRequest = Arc::new(move |line| client.request(line));
        embedded::check_node(&request)?;
        Ok(request)
    }

    fn connect(&self) -> Result<NodeRequest> {
        if let Ok(client) = self.client() {
            eprintln!(
                "AIDesk lobby attached to host: {}",
                self.identity.endpoint_id
            );
            return Ok(client);
        }
        // Node's identity lock arbitrates races and prevents replacing a live
        // host's IPC descriptor. A stale descriptor alone is not a live node.
        let devices = self.devices.as_ref().context(
            "AIDesk host is no longer available; run adrt host with the same data directory",
        )?;
        match self.runtime.block_on(Host::start(devices.clone())) {
            Ok(service) => *self.owned.lock().unwrap() = Some(service),
            Err(error) => {
                return self
                    .client()
                    .context(error)
                    .context("start or attach AIDesk lobby node");
            }
        }
        let request = self.client()?;
        eprintln!("AIDesk lobby host ready: {}", self.identity.endpoint_id);
        Ok(request)
    }

    fn stop(&self) {
        if let Some(service) = self.owned.lock().unwrap().take() {
            self.runtime.block_on(service.stop());
        }
    }

    /// Call once on the process main thread, outside a Tokio runtime.
    pub fn run(self) -> Result<()> {
        let key = self.identity.key_path.clone();
        let directory = self.directory.clone();
        let refresh_directory = self.refresh_directory.clone();
        let owner = Arc::new(self);
        let connect = owner.clone();
        let shutdown = owner.clone();
        let connected = refresh_directory.clone();
        let result = embedded::lobby(LobbyOptions {
            key,
            connect: Arc::new(move || {
                let request = connect.connect()?;
                if let Some(refresh) = &connected {
                    refresh();
                }
                Ok(request)
            }),
            shutdown: Arc::new(move || shutdown.stop()),
            directory,
            refresh_directory,
        });
        owner.stop();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aidesk_device::{
        AuthClient, ClientConfig, DeviceService, LocalDeviceInfo, MemorySessionStore,
    };
    use std::fs;

    fn fixture() -> Result<(
        tempfile::TempDir,
        Arc<tokio::runtime::Runtime>,
        LocalDeviceInfo,
    )> {
        let dir = tempfile::tempdir()?;
        fs::write(
            dir.path().join("settings.txt"),
            "public_relays=0\nlan_visible=0\n",
        )?;
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?,
        );
        let client = AuthClient::new(ClientConfig::new("http://127.0.0.1:9"))?;
        let mut service = DeviceService::with_data_dir(
            client,
            Arc::new(MemorySessionStore::default()),
            dir.path(),
        );
        let identity = runtime.block_on(service.prepare_local_identity())?;
        Ok((dir, runtime, identity))
    }

    #[test]
    fn lobby_owned_node_serves_cli_and_ui_and_releases_identity_on_exit() -> Result<()> {
        let (_dir, runtime, identity) = fixture()?;
        let key = fs::read(&identity.key_path)?;
        // A crashed process may have left an invalid IPC descriptor.
        fs::write(identity.key_path.with_file_name("node-ipc.json"), "stale")?;
        let lobby = Lobby::new(
            runtime.clone(),
            runtime.block_on(DeviceApi::for_test(&identity))?,
        );
        let request = lobby.connect()?;
        let checks = (|| -> Result<()> {
            let snapshot = request(&format!("snapshot\t{}-0\tfile-text", std::process::id()))?;
            anyhow::ensure!(snapshot.contains(&identity.endpoint_id));
            anyhow::ensure!(request("set-name\tAIDesk Lobby Test")?.starts_with("ok\t"));
            anyhow::ensure!(request("peek")?.contains("AIDesk Lobby Test"));
            crate::command::CommandClient::new(&identity)?;
            anyhow::ensure!(
                runtime
                    .block_on(Host::start(
                        runtime.block_on(DeviceApi::for_test(&identity))?
                    ))
                    .is_err()
            );
            Ok(())
        })();
        lobby.stop();
        lobby.stop();
        checks?;
        anyhow::ensure!(!identity.key_path.with_file_name("node-ipc.json").exists());
        anyhow::ensure!(fs::read(&identity.key_path)? == key);
        let restarted = runtime.block_on(Host::start(
            runtime.block_on(DeviceApi::for_test(&identity))?,
        ))?;
        runtime.block_on(restarted.stop());
        Ok(())
    }

    #[test]
    fn lobby_preparation_attaches_without_constructing_a_second_account_service() -> Result<()> {
        use clap::Parser;
        let (dir, runtime, identity) = fixture()?;
        let host = runtime.block_on(Host::start(
            runtime.block_on(DeviceApi::for_test(&identity))?,
        ))?;
        let checks = (|| -> Result<()> {
            let cli = crate::Cli::try_parse_from([
                "adrt",
                "--server",
                "invalid-account-origin",
                "--data-dir",
                dir.path().to_str().unwrap(),
                "lobby",
            ])?;
            let lobby = crate::lobby::prepare(cli, runtime.clone())?;
            anyhow::ensure!(lobby.devices.is_none());
            anyhow::ensure!(lobby.identity() == &identity);
            let request = lobby.connect()?;
            anyhow::ensure!(request("peek")?.contains(&identity.endpoint_id));
            lobby.stop();
            anyhow::ensure!(!host.is_closed());
            anyhow::ensure!(identity.key_path.with_file_name("node-ipc.json").exists());
            Ok(())
        })();
        runtime.block_on(host.stop());
        checks
    }

    #[test]
    fn lobby_attaches_to_existing_host_and_never_stops_it() -> Result<()> {
        let (_dir, runtime, identity) = fixture()?;
        let host_devices = runtime.block_on(DeviceApi::for_test(&identity))?;
        let host = runtime.block_on(Host::start(host_devices.clone()))?;
        let descriptor = identity.key_path.with_file_name("node-ipc.json");
        let before = fs::read(&descriptor)?;
        let lobby = Lobby::new(
            runtime.clone(),
            runtime.block_on(DeviceApi::for_test(&identity))?,
        );
        let checks = (|| -> Result<()> {
            let request = lobby.connect()?;
            anyhow::ensure!(lobby.owned.lock().unwrap().is_none());
            anyhow::ensure!(lobby.devices.as_ref().unwrap().heartbeat_status().state == "stopped");
            anyhow::ensure!(host_devices.heartbeat_status().state != "stopped");
            anyhow::ensure!(request("peek")?.contains(&identity.endpoint_id));
            lobby.stop();
            anyhow::ensure!(!host.is_closed());
            anyhow::ensure!(host_devices.heartbeat_status().state != "stopped");
            anyhow::ensure!(fs::read(&descriptor)? == before);
            anyhow::ensure!(request("peek")?.starts_with("ok\t"));
            Ok(())
        })();
        runtime.block_on(host.stop());
        anyhow::ensure!(host_devices.heartbeat_status().state == "stopped");
        checks
    }
}
