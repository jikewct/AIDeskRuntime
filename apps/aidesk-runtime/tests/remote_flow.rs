mod common;
use aidesk_device::LocalDeviceInfo;
use aidesk_rc::{CopyOptions, ExecOptions};
use aidesk_runtime::{Host, RuntimeClient};
use anyhow::{Context, Result, ensure};
use rc_ident::conn_code::ConnCode;
use std::{
    fs,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    time::Duration,
};
use tokio::time::{sleep, timeout};

// Pair through the authenticated rc wire protocol without exposing Host internals.
fn ask(node: &LocalDeviceInfo, request: &str) -> Result<String> {
    #[derive(serde::Deserialize)]
    struct Descriptor {
        address: SocketAddr,
        token: [u8; 32],
        endpoint_id: String,
    }
    let desc: Descriptor =
        serde_json::from_slice(&fs::read(node.key_path.with_file_name("node-ipc.json"))?)?;
    ensure!(desc.address.ip().is_loopback() && desc.endpoint_id == node.endpoint_id);
    let mut socket = TcpStream::connect_timeout(&desc.address, Duration::from_secs(5))?;
    socket.set_read_timeout(Some(Duration::from_secs(10)))?;
    socket.write_all(&desc.token)?;
    socket.write_all(&(request.len() as u32).to_be_bytes())?;
    socket.write_all(request.as_bytes())?;
    let mut size = [0; 4];
    socket.read_exact(&mut size)?;
    let size = u32::from_be_bytes(size) as usize;
    ensure!(size <= 4 * 1024 * 1024);
    let mut response = vec![0; size];
    socket.read_exact(&mut response)?;
    String::from_utf8(response)?
        .strip_prefix("ok\t")
        .map(str::to_owned)
        .context("test node request failed")
}

async fn pair(controller: &LocalDeviceInfo, host: &LocalDeviceInfo) -> Result<()> {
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
                fields.get(1) == Some(&host.endpoint_id.as_str())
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
    let controller_service = common::service(&dir.path().join("controller")).await?;
    let host_service = common::service(&dir.path().join("host")).await?;
    let controller_id = controller_service.local_device_info();
    let host_id = host_service.local_device_info();
    let controller = Host::start(controller_service, &[]).await?;
    let host = Host::start(
        host_service,
        std::slice::from_ref(&controller_id.endpoint_id),
    )
    .await?;
    let connect = || RuntimeClient::connect(controller_id.key_path.parent());
    let checks = async {
        pair(&controller_id, &host_id).await?;
        let client = connect().await?;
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

        let client = connect().await?;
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

        ask(&host_id, &format!("auto\t{}\t0", controller.endpoint_id()))?;
        let client = connect().await?;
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
    ensure!(connect().await.is_err());
    // rc's terminal handlers are process-wide, so keep the node scenarios sequential.
    copy_round_trips_nested_binary_files_and_reports_failures().await?;
    Ok(())
}

async fn copy_round_trips_nested_binary_files_and_reports_failures() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let controller_service = common::service(&dir.path().join("controller")).await?;
    let host_service = common::service(&dir.path().join("host")).await?;
    let controller_id = controller_service.local_device_info();
    let host_id = host_service.local_device_info();
    let controller = Host::start(controller_service, &[]).await?;
    let host = Host::start(
        host_service,
        std::slice::from_ref(&controller_id.endpoint_id),
    )
    .await?;
    let connect = || RuntimeClient::connect(controller_id.key_path.parent());
    let checks = async {
        pair(&controller_id, &host_id).await?;
        let source = dir.path().join("资料 with spaces");
        let remote = dir.path().join("remote");
        let download = dir.path().join("download");
        fs::create_dir_all(source.join("nested"))?;
        fs::create_dir(&remote)?;
        let binary: Vec<u8> = (0..=255).cycle().take(8192).collect();
        fs::write(source.join("nested/data.bin"), &binary)?;
        fs::write(source.join("skip.tmp"), b"excluded")?;
        let client = connect().await?;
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
        let client = connect().await?;
        let from = format!("{}:{}", host.endpoint_id(), uploaded.display());
        let to = download.to_string_lossy().into_owned();
        timeout(
            Duration::from_secs(20),
            tokio::task::spawn_blocking(move || client.copy(&from, &to, CopyOptions::default())),
        )
        .await???;
        ensure!(fs::read(download.join("nested/data.bin"))? == binary);

        let client = connect().await?;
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
            let client = connect().await?;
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
