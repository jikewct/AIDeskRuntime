mod common;
use aidesk_device::LocalDeviceInfo;
use aidesk_runtime::ExecOptions;
use aidesk_runtime::{CopyOptions, ScreenshotOptions, UiAction};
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

const CODE: &str = "0123456789";

// Only the account directory is simulated. Both rc nodes and the command are real.
async fn controller_with_target(
    path: &std::path::Path,
    target: &LocalDeviceInfo,
) -> Result<(
    aidesk_device::DeviceService,
    tokio::task::JoinHandle<std::io::Result<()>>,
)> {
    use aidesk_device::{
        AuthClient, ClientConfig, DeviceService, MemorySessionStore, SessionStore,
    };
    use axum::{Json, Router, routing::get};
    use serde_json::json;
    use std::{
        sync::Arc,
        time::{SystemTime, UNIX_EPOCH},
    };
    fs::create_dir_all(path)?;
    fs::write(
        path.join("settings.txt"),
        "public_relays=0\nlan_visible=0\n",
    )?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let mut config = ClientConfig::new(format!("http://{}", listener.local_addr()?));
    config.use_proxy_env = false;
    let client = AuthClient::new(config)?;
    let store = Arc::new(MemorySessionStore::default());
    let user =
        json!({"id":"1","username":"alice","role":"user","status":"active","created_at":"now"});
    store.save(
        client.server_origin(),
        &serde_json::from_value(json!({
            "user": user, "access_token":"a".repeat(64),
            "expires_at":SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()+3600
        }))?,
    )?;
    let device = json!({"id":"2","device_code":CODE,"name":"Target","platform":std::env::consts::OS,
        "endpoint_id":target.endpoint_id,"runtime_version":"1","created_at":"now"});
    let page = json!({"devices":[device],"next_cursor":null});
    let app = Router::new()
        .route("/api/v1/auth/me", get(move || async move { Json(user) }))
        .route("/api/v1/devices", get(move || async move { Json(page) }))
        .route(
            "/api/v1/devices/0123456789",
            get(move || async move { Json(device) }),
        );
    let http = tokio::spawn(async move { axum::serve(listener, app).await });
    Ok((
        DeviceService::with_data_dir(client, store, path).await?,
        http,
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminal_commands_use_local_ipc_and_enforce_host_authorization() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let host_service = common::service(&dir.path().join("host")).await?;
    let host_id = host_service.local_device_info();
    let (controller_service, http) =
        controller_with_target(&dir.path().join("controller"), &host_id).await?;
    let controller_id = controller_service.local_device_info();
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
        let remote = client.remote();
        let target = remote.resolve(CODE).await?;
        ensure!(target.endpoint_id == host.endpoint_id() && target.name == "Target");
        let command = if cfg!(windows) {
            "Write-Output aidesk-stdout; [Console]::Error.WriteLine('aidesk-stderr'); exit 7"
        } else {
            "echo aidesk-stdout; echo aidesk-stderr >&2; exit 7"
        };
        let result = timeout(
            Duration::from_secs(20),
            remote.exec(CODE, command, Default::default()),
        )
        .await??;
        ensure!(result.exit_code == 7 && !result.timed_out && !result.truncated);
        ensure!(result.stdout.trim() == "aidesk-stdout" && result.stderr.trim() == "aidesk-stderr");
        let cli = std::process::Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
            .arg("--data-dir")
            .arg(controller_id.key_path.parent().unwrap())
            .args(["exec", CODE, "--json", command])
            .output()?;
        ensure!(
            cli.status.code() == Some(7),
            "{}",
            String::from_utf8_lossy(&cli.stderr)
        );
        let json: serde_json::Value = serde_json::from_slice(&cli.stdout)?;
        ensure!(
            json["exit_code"] == 7
                && json["stdout"] == result.stdout
                && json["stderr"] == result.stderr
        );
        // The CLI still accepts a script on stdin and streams raw output without JSON.
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
            .arg("--data-dir")
            .arg(controller_id.key_path.parent().unwrap())
            .args(["exec", CODE, "--stdin"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(command.as_bytes())?;
        let streamed = child.wait_with_output()?;
        ensure!(
            streamed.status.code() == Some(7),
            "{}",
            String::from_utf8_lossy(&streamed.stderr)
        );
        ensure!(streamed.stdout == result.stdout.as_bytes());
        ensure!(String::from_utf8_lossy(&streamed.stderr).contains("aidesk-stderr"));

        let limited = remote
            .exec(
                CODE,
                "echo abcdefghijklmnopqrstuvwxyz; exit 124",
                ExecOptions {
                    max_output: 10,
                    ..Default::default()
                },
            )
            .await?;
        ensure!(limited.exit_code == 124 && !limited.timed_out && limited.truncated);
        ensure!(
            limited.stdout.starts_with("abcd")
                && limited.stdout.contains("truncated")
                && limited.stdout.trim().ends_with("xyz")
        );
        let command = if cfg!(windows) {
            "Start-Sleep -Seconds 5"
        } else {
            "sleep 5"
        };
        let result = timeout(
            Duration::from_secs(10),
            remote.exec(
                CODE,
                command,
                ExecOptions {
                    timeout_secs: 1,
                    ..Default::default()
                },
            ),
        )
        .await??;
        ensure!(result.exit_code == 124 && result.timed_out);
        timeout(
            Duration::from_secs(30),
            structured_operations(&client, dir.path()),
        )
        .await??;
        ask(&host_id, &format!("auto\t{}\t0", controller.endpoint_id()))?;
        // Elevated requests must fail without a grant, without waiting for a desktop prompt.
        let denied = timeout(
            Duration::from_secs(20),
            remote.exec(
                CODE,
                "echo must-not-run",
                ExecOptions {
                    admin: true,
                    ..Default::default()
                },
            ),
        )
        .await?;
        ensure!(
            denied.is_err(),
            "host accepted a command without auto-accept authorization"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    tokio::join!(controller.stop(), host.stop());
    http.abort();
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

async fn structured_operations(client: &RuntimeClient, root: &std::path::Path) -> Result<()> {
    let remote = client.remote();
    let source = root.join("source");
    let uploaded = root.join("uploaded");
    let dest = root.join("downloaded");
    fs::create_dir_all(source.join("nested"))?;
    let data: Vec<u8> = (0..=255).cycle().take(8192).collect();
    fs::write(source.join("nested/data.bin"), &data)?;
    fs::write(source.join("skip.tmp"), b"excluded")?;
    let path = uploaded.to_str().unwrap();
    let small = CopyOptions {
        max_bytes: 8191,
        ..Default::default()
    };
    ensure!(
        remote
            .upload(CODE, &source, "relative", Default::default())
            .await
            .is_err()
    );
    ensure!(
        remote
            .download(CODE, path, "relative", Default::default())
            .await
            .is_err()
    );
    let foreign = if cfg!(windows) {
        "/root/test"
    } else {
        "C:/test"
    };
    ensure!(
        remote
            .download(CODE, foreign, &dest, Default::default())
            .await
            .unwrap_err()
            .to_string()
            .contains("absolute path")
    );
    let result = remote
        .upload(
            CODE,
            &source,
            path,
            CopyOptions {
                max_bytes: 8192,
                excludes: vec!["*.tmp".into()],
                admin: false,
            },
        )
        .await?;
    ensure!((result.files, result.bytes) == (1, 8192));
    ensure!(!uploaded.join("skip.tmp").exists());
    ensure!(
        remote
            .download(CODE, path, root.join("limited"), small.clone())
            .await
            .is_err()
    );
    let result = remote
        .download(CODE, path, &dest, Default::default())
        .await?;
    ensure!((result.files, result.bytes) == (1, 8192));
    ensure!(fs::read(dest.join("nested/data.bin"))? == data);
    ensure!(
        remote
            .upload(CODE, source.join("nested/data.bin"), path, small)
            .await
            .is_err()
    );
    ensure!(
        remote
            .download(
                CODE,
                root.join("missing").to_str().unwrap(),
                &dest,
                Default::default()
            )
            .await
            .is_err()
    );
    let windows = remote
        .windows(CODE, Some("aidesk-test-no-such-window"), 0.0)
        .await;
    let options = ScreenshotOptions {
        region: Some([0, 0, 8, 8]),
        format: Some("png".into()),
        ..Default::default()
    };
    #[cfg(not(feature = "desktop"))]
    {
        ensure!(
            windows
                .unwrap_err()
                .to_string()
                .contains("unavailable on this headless host")
        );
        ensure!(remote.screenshot(CODE, options).await.is_err());
        ensure!(remote.ui_action(CODE, UiAction::tree(None)).await.is_err());
    }
    #[cfg(feature = "desktop")]
    {
        let list = windows?;
        ensure!(list.windows.is_empty());
        if cfg!(windows) && !list.monitors.is_empty() {
            let shot = remote.screenshot(CODE, options).await?;
            ensure!(
                shot.bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                    && shot.format == "png"
                    && shot.width == 8
                    && shot.height == 8
            );
        }
        ensure!(
            remote
                .ui_action(CODE, UiAction::tree(Some(u64::MAX - 1)))
                .await
                .is_err()
        );
        use aidesk_runtime::{SessionPhase, ViewOptions};
        let options = || ViewOptions {
            executable: Some(env!("CARGO_BIN_EXE_aidesk-runtime").into()),
            view_only: true,
            no_public: true,
            seconds: Some(2),
            ..Default::default()
        };
        let mut handle = remote.open_view(CODE, options()).await?;
        ensure!(handle.next_event().await.unwrap().phase == SessionPhase::Connecting);
        ensure!(remote.open_view(CODE, options()).await.is_err());
        handle.close();
        handle.close();
        let mut last = None;
        while let Some(event) = handle.next_event().await {
            ensure!(event.target == handle.target && event.local_id == handle.local_id);
            last = Some(event.phase);
        }
        ensure!(
            last == Some(SessionPhase::Cancelled),
            "unexpected viewer state {last:?}"
        );
        let mut missing = options();
        missing.executable = Some(root.join("missing-viewer"));
        let mut retry = remote.open_view(CODE, missing).await?;
        ensure!(retry.next_event().await.unwrap().phase == SessionPhase::Connecting);
        ensure!(retry.next_event().await.unwrap().phase == SessionPhase::Failed);
        ensure!(retry.next_event().await.is_none());
        ensure!(client.status().await.is_ok());
    }
    Ok(())
}

/// Run inside a terminal. Enter "exit 7" in the first shell. The second
/// connection is interrupted by stopping the test host.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an interactive terminal"]
async fn shell_restores_terminal_after_exit_and_disconnect() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let target = common::service(&dir.path().join("host")).await?;
    let host_id = target.local_device_info();
    let (service, http) = controller_with_target(&dir.path().join("controller"), &host_id).await?;
    let controller_id = service.local_device_info();
    let controller = Host::start(service, &[]).await?;
    let host = Host::start(target, std::slice::from_ref(&controller_id.endpoint_id)).await?;
    pair(&controller_id, &host_id).await?;
    let client = RuntimeClient::connect(controller_id.key_path.parent()).await?;
    let remote = client.remote();
    ensure!(remote.shell(CODE).await? == 7);
    println!("Starting disconnect test");
    let (result, ()) = tokio::join!(remote.shell(CODE), async {
        sleep(Duration::from_secs(4)).await;
        host.stop().await;
    });
    controller.stop().await;
    http.abort();
    ensure!(result.is_err());
    println!("Enter restored to verify terminal input");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    ensure!(line.trim() == "restored");
    Ok(())
}

#[path = "remote_flow/file_sessions.rs"]
mod file_sessions;
