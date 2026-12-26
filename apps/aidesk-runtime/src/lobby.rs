use anyhow::Result;

#[cfg(feature = "desktop")]
mod directory;
#[cfg(feature = "desktop")]
mod node;

/// The lobby's native event loop owns the main thread, outside Tokio.
pub(crate) fn run(cli: crate::Cli) -> Result<()> {
    #[cfg(not(feature = "desktop"))]
    {
        let _ = cli;
        anyhow::bail!(
            "lobby requires a desktop build: cargo build -p aidesk-runtime --features desktop --locked"
        );
    }
    #[cfg(feature = "desktop")]
    {
        use std::sync::Arc;
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()?,
        );
        let lobby = prepare(cli, runtime.clone())?;
        let directory = directory::Directory::start(&runtime, lobby.identity().clone());
        let state = directory.state.clone();
        let refresh = directory.refresh.clone();
        lobby
            .with_directory(
                Arc::new(move || state.read().unwrap().clone()),
                Arc::new(move || refresh.notify_one()),
            )
            .run()
    }
}

#[cfg(feature = "desktop")]
fn prepare(
    cli: crate::Cli,
    runtime: std::sync::Arc<tokio::runtime::Runtime>,
) -> Result<node::Lobby> {
    use aidesk_device::{AuthClient, ClientConfig, DeviceService, KeyringSessionStore};
    use std::sync::Arc;
    if let Ok(host) = runtime.block_on(crate::runtime_client::RuntimeClient::connect(
        cli.data_dir.as_deref(),
    )) {
        return Ok(node::Lobby::attached(runtime, host.identity().clone()));
    }
    // Preserve the existing convenient local bootstrap when there is no Host.
    // No account service is constructed on the normal attach path.
    let mut config = ClientConfig::new(cli.server);
    config.use_proxy_env = !cli.no_proxy;
    let client = AuthClient::new(config)?;
    let service = runtime.block_on(async {
        match cli.data_dir {
            Some(dir) => {
                DeviceService::with_data_dir(client, Arc::new(KeyringSessionStore), dir).await
            }
            None => DeviceService::new(client, Arc::new(KeyringSessionStore)).await,
        }
    })?;
    let devices = Arc::new(crate::device_api::DeviceApi::new(service));
    Ok(node::Lobby::new(runtime, devices))
}
