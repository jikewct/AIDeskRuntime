mod common;
use aidesk_runtime::{Host, RuntimeClient};
use anyhow::{Result, ensure};
use std::fs;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_start_failure_releases_node_and_duplicate_host_keeps_descriptor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let start = || async { Host::start(common::service(dir.path()).await?, &[]).await };
    let descriptor = dir.path().join("node-ipc.json");
    fs::create_dir(&descriptor)?;
    ensure!(start().await.is_err());
    fs::remove_dir(&descriptor)?;
    let host = start().await?;
    let before = fs::read(&descriptor)?;
    let checks = async {
        ensure!(start().await.is_err());
        ensure!(fs::read(&descriptor)? == before);
        let client = RuntimeClient::connect(Some(dir.path())).await?;
        ensure!(client.info().await?.endpoint_id == host.endpoint_id());
        drop(client);
        ensure!(
            RuntimeClient::connect(Some(dir.path()))
                .await?
                .info()
                .await?
                .heartbeat
                .state
                != "stopped"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    host.stop().await;
    checks?;
    ensure!(!descriptor.exists());
    let restarted = start().await?;
    restarted.stop().await;
    Ok(())
}
