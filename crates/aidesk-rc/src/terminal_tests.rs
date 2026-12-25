use super::*;
use aidesk_device::{AuthClient, ClientConfig, DeviceService, MemorySessionStore};
use rc_ident::conn_code::ConnCode;
use std::{fs, path::Path, sync::Arc, time::Duration};
use tokio::time::{sleep, timeout};

async fn identity(path: &Path) -> Result<LocalDeviceInfo> {
    fs::create_dir_all(path)?;
    fs::write(
        path.join("settings.txt"),
        "public_relays=0\nlan_visible=0\n",
    )?;
    let client = AuthClient::new(ClientConfig::new("http://127.0.0.1:9"))?;
    DeviceService::with_data_dir(client, Arc::new(MemorySessionStore::default()), path)
        .prepare_local_identity()
        .await
        .map_err(Into::into)
}

fn ask(node: &Node, request: &str) -> Result<String> {
    node.request(request)
        .strip_prefix("ok\t")
        .map(str::to_owned)
        .context("test node request failed")
}

async fn pair(controller: &RcService, host: &RcService) -> Result<()> {
    let issued = ask(&host.node, "code")?;
    let (mut code, _) = ConnCode::find(&issued).context("missing connection code")?;
    code.addrs
        .retain(|address| address.is_ipv4() && !address.ip().is_loopback());
    ensure!(
        !code.addrs.is_empty(),
        "test requires a non-loopback IPv4 interface"
    );
    ask(&controller.node, &format!("paste\t{}", code.encode()))?;
    timeout(Duration::from_secs(20), async {
        loop {
            let snapshot = ask(&controller.node, "peek")?;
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
    let controller = RcService::start(&controller_id).await?;
    let host =
        RcService::start_with_allowed(&host_id, &[controller_id.endpoint_id.clone()]).await?;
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

        ask(
            &host.node,
            &format!("auto\t{}\t0", controller.endpoint_id()),
        )?;
        let client = CommandClient::new(&controller_id)?;
        let target = host.endpoint_id();
        let denied = timeout(
            Duration::from_secs(20),
            tokio::task::spawn_blocking(move || {
                client.exec(&target, "echo must-not-run", ExecOptions::default())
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
    Ok(())
}
