mod common;
use aidesk_runtime::{Host, RuntimeClient};
use anyhow::{Result, ensure};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_only_affects_the_selected_host_and_is_idempotent() -> Result<()> {
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    let host = Host::start(common::service(first.path()).await?, &[]).await?;
    let other = Host::start(common::service(second.path()).await?, &[]).await?;
    let stop = |path: std::path::PathBuf| {
        tokio::task::spawn_blocking(move || {
            std::process::Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
                .arg("--data-dir")
                .arg(path)
                .arg("host-stop")
                .output()
        })
    };
    let command = stop(first.path().to_owned());
    tokio::time::timeout(std::time::Duration::from_secs(5), host.stop_requested()).await?;
    host.stop().await;
    ensure!(command.await??.status.success());
    ensure!(stop(first.path().to_owned()).await??.status.success());
    ensure!(!first.path().join("node-ipc.json").exists());
    ensure!(
        RuntimeClient::connect(Some(second.path()))
            .await?
            .info()
            .await?
            .endpoint_id
            == other.endpoint_id()
    );
    other.stop().await;
    Ok(())
}
