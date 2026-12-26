use aidesk_device::{AuthClient, ClientConfig, DeviceService, MemorySessionStore};
use aidesk_rc::RcService;
use anyhow::{Result, ensure};
use std::{fs, sync::Arc, time::Duration};
use tokio::time::timeout;

#[tokio::test]
async fn service_uses_device_identity_rejects_duplicates_and_restarts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("settings.txt"),
        "public_relays=0\nlan_visible=0\n",
    )?;
    let client = AuthClient::new(ClientConfig::new("http://127.0.0.1:9"))?;
    let mut devices =
        DeviceService::with_data_dir(client, Arc::new(MemorySessionStore::default()), dir.path());
    let identity = devices.prepare_local_identity().await?;
    let key = fs::read(&identity.key_path)?;
    let rc = timeout(Duration::from_secs(15), RcService::start(&identity)).await??;
    let checks = async {
        ensure!(rc.endpoint_id() == identity.endpoint_id && !rc.is_closed());
        ensure!(
            !dir.path().join("node-ipc.json").exists(),
            "RcService must not start Runtime IPC"
        );
        match timeout(Duration::from_secs(15), RcService::start(&identity)).await? {
            Ok(duplicate) => {
                duplicate.stop().await;
                anyhow::bail!("duplicate identity was accepted");
            }
            Err(error) => ensure!(format!("{error:#}").contains("another remote-control process")),
        }
        ensure!(
            !rc.is_closed(),
            "duplicate startup disrupted the first node"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    timeout(Duration::from_secs(5), rc.stop()).await?;
    checks?;
    ensure!(rc.is_closed());

    let restarted = timeout(Duration::from_secs(15), RcService::start(&identity)).await??;
    let id = restarted.endpoint_id();
    timeout(Duration::from_secs(5), restarted.stop()).await?;
    ensure!(id == identity.endpoint_id && restarted.is_closed());
    ensure!(fs::read(&identity.key_path)? == key);
    Ok(())
}
