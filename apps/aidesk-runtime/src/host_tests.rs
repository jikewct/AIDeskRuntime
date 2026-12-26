use super::*;
use crate::command::CommandClient;
use aidesk_device::{AuthClient, ClientConfig, DeviceService, MemorySessionStore};
use aidesk_rc::{CopyOptions, ExecOptions};
use anyhow::{Context, ensure};
use rc_ident::conn_code::ConnCode;
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};

async fn identity(path: &Path) -> Result<aidesk_device::LocalDeviceInfo> {
    fs::create_dir_all(path)?;
    fs::write(
        path.join("settings.txt"),
        "public_relays=0\nlan_visible=0\n",
    )?;
    let client = AuthClient::new(ClientConfig::new("http://127.0.0.1:9"))?;
    DeviceService::with_data_dir(client, Arc::new(MemorySessionStore::default()), path)
        .await
        .map(|service| service.local_device_info())
        .map_err(Into::into)
}

fn ask(node: &Host, request: &str) -> Result<String> {
    node.request(request)
        .strip_prefix("ok\t")
        .map(str::to_owned)
        .context("test node request failed")
}

async fn pair(controller: &Host, host: &Host) -> Result<()> {
    let issued = ask(host, "code")?;
    let (mut code, _) = ConnCode::find(&issued).context("missing connection code")?;
    code.addrs
        .retain(|address| address.is_ipv4() && !address.ip().is_loopback());
    ensure!(
        !code.addrs.is_empty(),
        "test requires a non-loopback IPv4 interface"
    );
    ask(controller, &format!("paste\t{}", code.encode()))?;
    timeout(Duration::from_secs(20), async {
        loop {
            let snapshot = ask(controller, "peek")?;
            if snapshot.lines().any(|line| {
                let fields: Vec<_> = line.split('\t').collect();
                fields.get(1) == Some(&host.endpoint_id().as_str())
                    && fields.get(5) == Some(&"online")
            }) {
                return Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_commands_use_local_ipc_and_enforce_host_authorization() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let controller_id = identity(&dir.path().join("controller")).await?;
    let host_id = identity(&dir.path().join("host")).await?;
    let controller = Host::start(DeviceApi::for_test(&controller_id).await?).await?;
    let host = Host::start_with_allowed(
        DeviceApi::for_test(&host_id).await?,
        &[controller_id.endpoint_id.clone()],
    )
    .await?;
    let checks = async {
        pair(&controller, &host).await?;
        let client = CommandClient::new(&controller_id)?;
        let target = host.endpoint_id();
        let command = if cfg!(windows) {
            "Write-Output aidesk-stdout; [Console]::Error.WriteLine('aidesk-stderr'); exit 7"
        } else {
            "echo aidesk-stdout; echo aidesk-stderr >&2; exit 7"
        };
        let code = timeout(
            Duration::from_secs(20),
            tokio::task::spawn_blocking(move || {
                client.exec(
                    &target,
                    command,
                    ExecOptions {
                        json: true,
                        ..Default::default()
                    },
                )
            }),
        )
        .await???;
        ensure!(code == 7, "remote exit code was not preserved");

        let client = CommandClient::new(&controller_id)?;
        let target = host.endpoint_id();
        let command = if cfg!(windows) {
            "Start-Sleep -Seconds 5"
        } else {
            "sleep 5"
        };
        let code = timeout(
            Duration::from_secs(10),
            tokio::task::spawn_blocking(move || {
                client.exec(
                    &target,
                    command,
                    ExecOptions {
                        timeout_secs: 1,
                        json: true,
                        ..Default::default()
                    },
                )
            }),
        )
        .await???;
        ensure!(code == 124, "remote timeout was not preserved");

        ask(&host, &format!("auto\t{}\t0", controller.endpoint_id()))?;
        let client = CommandClient::new(&controller_id)?;
        let target = host.endpoint_id();
        let denied = timeout(
            Duration::from_secs(20),
            tokio::task::spawn_blocking(move || {
                // Desktop builds can ask for ordinary terminal consent. An
                // elevated request must be refused without an auto-accept grant,
                // so this check never depends on a human dismissing a popup.
                client.exec(
                    &target,
                    "echo must-not-run",
                    ExecOptions {
                        admin: true,
                        ..Default::default()
                    },
                )
            }),
        )
        .await??;
        ensure!(
            denied.is_err(),
            "host accepted a command without auto-accept authorization"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    tokio::join!(controller.stop(), host.stop());
    checks?;
    ensure!(
        !controller_id
            .key_path
            .with_file_name("node-ipc.json")
            .exists()
    );
    ensure!(CommandClient::new(&controller_id).is_err());
    // rc's terminal handlers are process-wide, so keep the node scenarios sequential.
    copy_round_trips_nested_binary_files_and_reports_failures().await?;
    Ok(())
}

async fn copy_round_trips_nested_binary_files_and_reports_failures() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let controller_id = identity(&dir.path().join("controller")).await?;
    let host_id = identity(&dir.path().join("host")).await?;
    let controller = Host::start(DeviceApi::for_test(&controller_id).await?).await?;
    let host = Host::start_with_allowed(
        DeviceApi::for_test(&host_id).await?,
        &[controller_id.endpoint_id.clone()],
    )
    .await?;
    let checks = async {
        pair(&controller, &host).await?;
        let source = dir.path().join("资料 with spaces");
        let remote = dir.path().join("remote");
        let download = dir.path().join("download");
        fs::create_dir_all(source.join("nested"))?;
        fs::create_dir(&remote)?;
        let binary: Vec<u8> = (0..=255).cycle().take(8192).collect();
        fs::write(source.join("nested/data.bin"), &binary)?;
        fs::write(source.join("skip.tmp"), b"excluded")?;
        let client = CommandClient::new(&controller_id)?;
        let from = source.to_string_lossy().into_owned();
        let to = format!("{}:{}", host.endpoint_id(), remote.display());
        timeout(
            Duration::from_secs(20),
            tokio::task::spawn_blocking(move || {
                client.copy(
                    &from,
                    &to,
                    CopyOptions {
                        excludes: vec!["*.tmp".into()],
                        ..Default::default()
                    },
                )
            }),
        )
        .await???;
        let uploaded = remote.join("资料 with spaces");
        ensure!(fs::read(uploaded.join("nested/data.bin"))? == binary);
        ensure!(!uploaded.join("skip.tmp").exists());
        let client = CommandClient::new(&controller_id)?;
        let from = format!("{}:{}", host.endpoint_id(), uploaded.display());
        let to = download.to_string_lossy().into_owned();
        timeout(
            Duration::from_secs(20),
            tokio::task::spawn_blocking(move || client.copy(&from, &to, CopyOptions::default())),
        )
        .await???;
        ensure!(fs::read(download.join("nested/data.bin"))? == binary);

        let client = CommandClient::new(&controller_id)?;
        let from = format!("{}:{}/missing.txt", host.endpoint_id(), remote.display());
        let to = dir
            .path()
            .join("missing-download")
            .to_string_lossy()
            .into_owned();
        let result = timeout(
            Duration::from_secs(20),
            tokio::task::spawn_blocking(move || client.copy(&from, &to, CopyOptions::default())),
        )
        .await??;
        ensure!(result.is_err(), "nonexistent remote source was accepted");

        #[cfg(not(feature = "desktop"))]
        {
            let client = CommandClient::new(&controller_id)?;
            let target = host.endpoint_id();
            let result = timeout(
                Duration::from_secs(20),
                tokio::task::spawn_blocking(move || client.windows(&target, None, 0.0, true)),
            )
            .await??;
            ensure!(result.is_err_and(|error| {
                error
                    .to_string()
                    .contains("unavailable on this headless host")
            }));
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    tokio::join!(controller.stop(), host.stop());
    checks
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ipc_start_failure_releases_node_and_duplicate_host_keeps_descriptor() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let identity = identity(dir.path()).await?;
    let descriptor = dir.path().join("node-ipc.json");
    fs::create_dir(&descriptor)?;
    ensure!(
        Host::start(DeviceApi::for_test(&identity).await?)
            .await
            .is_err()
    );
    fs::remove_dir(&descriptor)?;
    let host = Host::start(DeviceApi::for_test(&identity).await?).await?;
    let before = fs::read(&descriptor)?;
    let checks = async {
        ensure!(
            Host::start(DeviceApi::for_test(&identity).await?)
                .await
                .is_err()
        );
        ensure!(fs::read(&descriptor)? == before);
        let client = crate::ipc::Client::load(&identity.key_path, &identity.endpoint_id)?;
        let reply = tokio::task::spawn_blocking(move || client.request("peek")).await??;
        ensure!(reply.contains(&identity.endpoint_id));
        Ok::<_, anyhow::Error>(())
    }
    .await;
    host.stop().await;
    checks?;
    ensure!(!descriptor.exists());
    let restarted = Host::start(DeviceApi::for_test(&identity).await?).await?;
    restarted.stop().await;
    Ok(())
}
