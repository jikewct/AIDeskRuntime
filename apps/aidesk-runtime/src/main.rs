use aidesk_device::{AuthClient, ClientConfig, DeviceService, KeyringSessionStore};
use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use host::Host;
use std::{path::PathBuf, sync::Arc};

mod command;
mod copy;
mod desktop;
#[cfg(feature = "desktop")]
mod desktop_bridge;
mod device_api;
mod heartbeat;
mod host;
mod ipc;
mod lobby;
mod runtime_client;
mod terminal;
mod view;

#[derive(Parser)]
#[command(about = "AIDesk device client and communication host")]
struct Cli {
    /// Account server for a new host/lobby. Business commands use the running Host's configuration.
    #[arg(
        long,
        env = "AIDESK_SERVER_URL",
        default_value = "http://127.0.0.1:8080"
    )]
    server: String,
    /// Disable proxy environment variables when starting a host/lobby.
    #[arg(long, global = true)]
    no_proxy: bool,
    /// Local device data directory; defaults to ~/.aidesk.
    #[arg(long, env = "AIDESK_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    RegisterAccount {
        #[arg(long)]
        username: String,
    },
    Login {
        #[arg(long)]
        username: String,
    },
    Me,
    Logout,
    Devices,
    /// Initialize or show this Runtime's persistent device identity (no login required).
    Identity,
    /// Run the communication node in the foreground (no login required).
    Host {
        /// Persistently authorize this controller endpoint ID (repeatable).
        #[arg(long)]
        allow: Vec<String>,
    },
    /// Run a command on a device belonging to the current account.
    Exec(terminal::ExecArgs),
    /// Open an interactive remote shell in this terminal.
    Shell {
        device_code: String,
    },
    /// Copy between a local path and device_code:path.
    Cp(copy::CopyArgs),
    #[command(subcommand)]
    Desktop(desktop::DesktopCommand),
    /// Open the remote desktop in a native window (requires a desktop build).
    View(view::ViewArgs),
    /// Open the native lobby and tray (requires a desktop build; no login required).
    Lobby,
    #[cfg(feature = "desktop")]
    #[command(name = "__rc-view", hide = true)]
    RcView {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        arguments: Vec<std::ffi::OsString>,
    },
    #[cfg(feature = "desktop")]
    #[command(name = "__rc-shell", hide = true)]
    RcShell {
        #[arg(long)]
        key: PathBuf,
        endpoint_id: String,
    },
    #[cfg(feature = "desktop")]
    #[command(name = "audio-agent", hide = true)]
    AudioAgent,
    #[cfg(all(feature = "desktop", target_os = "macos"))]
    #[command(name = "privacy-cover", hide = true)]
    PrivacyCover {
        #[arg(long, default_value = "", allow_hyphen_values = true)]
        name: String,
    },
    /// Keep reporting this device's presence every 30 seconds until Ctrl-C.
    Heartbeat {
        device_code: String,
        /// Send one heartbeat and exit.
        #[arg(long)]
        once: bool,
    },
    RegisterDevice {
        #[arg(long)]
        name: String,
        #[arg(long, default_value = std::env::consts::OS)]
        platform: String,
    },
    /// Bind this device to the logged-in account (also used to rebind after unbinding).
    BindDevice {
        #[arg(long)]
        name: String,
    },
    ShowDevice {
        device_code: String,
    },
    RenameDevice {
        device_code: String,
        #[arg(long)]
        name: String,
    },
    UnbindDevice {
        device_code: String,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    #[cfg(feature = "desktop")]
    if matches!(
        &cli.command,
        Command::Lobby | Command::View(_) | Command::RcView { .. }
    ) {
        desktop_bridge::install()?;
    }
    #[cfg(feature = "desktop")]
    if let Some(result) = view::run_internal(&cli.command) {
        let code = match result {
            Ok(code) => code,
            Err(error) => {
                eprintln!("{error:#}");
                255
            }
        };
        std::process::exit(code);
    }
    #[cfg(not(feature = "desktop"))]
    if matches!(&cli.command, Command::View(_)) {
        anyhow::bail!(
            "view requires a desktop build: cargo build -p aidesk-runtime --features desktop --locked"
        );
    }
    if matches!(&cli.command, Command::Lobby) {
        return lobby::run(cli);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    if matches!(
        &cli.command,
        Command::Exec(_)
            | Command::Shell { .. }
            | Command::Cp(_)
            | Command::Desktop(_)
            | Command::View(_)
    ) {
        let prepared = runtime.block_on(terminal::prepare(&cli));
        drop(runtime);
        let code = match prepared.and_then(|prepared| terminal::run(cli.command, prepared)) {
            Ok(code) => code,
            Err(error) => {
                eprintln!("{error:#}");
                255
            }
        };
        std::process::exit(code);
    }
    #[cfg(feature = "desktop")]
    if matches!(&cli.command, Command::Host { .. }) {
        return aidesk_rc::host_process(move || runtime.block_on(run(cli)));
    }
    runtime.block_on(run(cli))
}

async fn run(cli: Cli) -> Result<()> {
    // Only bootstrap creates an account service or initializes an identity.
    if matches!(&cli.command, Command::Host { .. } | Command::Identity) {
        let mut config = ClientConfig::new(cli.server);
        config.use_proxy_env = !cli.no_proxy;
        let client = AuthClient::new(config)?;
        let mut service = match cli.data_dir {
            Some(data_dir) => {
                DeviceService::with_data_dir(client, Arc::new(KeyringSessionStore), data_dir)
            }
            None => DeviceService::new(client, Arc::new(KeyringSessionStore)),
        };
        let identity = service.prepare_local_identity().await?;
        if let Command::Host { allow } = cli.command {
            let shutdown = host_shutdown_signal()?;
            let host =
                Host::start_with_allowed(Arc::new(device_api::DeviceApi::new(service)?), &allow)
                    .await?;
            eprintln!("AIDesk host ready: {} (Ctrl-C to stop)", host.endpoint_id());
            let result = shutdown.await;
            host.stop().await;
            return result;
        }
        println!("{}", serde_json::to_string_pretty(&identity)?);
        return Ok(());
    }

    let host = runtime_client::RuntimeClient::connect(cli.data_dir.as_deref()).await?;
    use serde_json::json;
    let registering = matches!(&cli.command, Command::RegisterAccount { .. });
    let output = match cli.command {
        Command::RegisterAccount { username } | Command::Login { username } => {
            eprintln!("Account server (Host): {}", host.server_origin());
            let password = rpassword::prompt_password("Account password (12-128 characters): ")?;
            let method = if registering {
                "auth.register"
            } else {
                "auth.login"
            };
            host.request(method, json!({"username": username, "password": password}))
                .await?
        }
        Command::Logout => host.request("auth.logout", json!({})).await?,
        Command::Me => host.request("auth.me", json!({})).await?,
        Command::Devices => host.request("device.list", json!({})).await?,
        Command::RegisterDevice { name, platform } => {
            ensure!(
                platform == std::env::consts::OS,
                "device platform is determined by the Host; --platform must match the local platform"
            );
            host.request("device.register", json!({"name":name}))
                .await?
        }
        Command::BindDevice { name } => host.request("device.bind", json!({"name":name})).await?,
        Command::ShowDevice { device_code } => {
            host.request("device.get", json!({"device_code":device_code}))
                .await?
        }
        Command::RenameDevice { device_code, name } => {
            host.request(
                "device.rename",
                json!({"device_code":device_code,"name":name}),
            )
            .await?
        }
        Command::UnbindDevice { device_code } => {
            host.request("device.unbind", json!({"device_code":device_code}))
                .await?
        }
        Command::Heartbeat { device_code, once } => {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = shutdown_signal() => break,
                    _ = interval.tick() => {
                        match host.request("device.heartbeat", json!({"device_code":device_code})).await {
                            Ok(device) => println!("{}", serde_json::to_string(&device)?),
                            Err(error) => {
                                let retry = error.downcast_ref::<runtime_client::RemoteError>().is_some_and(|error| matches!(error.code.as_str(), "network_error" | "rate_limited" | "server_error" | "busy"));
                                if once || !retry { return Err(error); }
                                eprintln!("Heartbeat failed; retrying in 30 seconds: {error}");
                            }
                        }
                        if once { break; }
                    }
                }
            }
            serde_json::Value::Null
        }
        _ => unreachable!(
            "bootstrap, desktop and remote commands are dispatched before account requests"
        ),
    };
    if !output.is_null() {
        println!("{}", serde_json::to_string_pretty(&output)?);
    }
    Ok(())
}

fn host_shutdown_signal() -> Result<impl std::future::Future<Output = Result<()>>> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        let mut interrupt =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
        Ok(async move {
            tokio::select! { _ = interrupt.recv() => {}, _ = terminate.recv() => {} }
            Ok(())
        })
    }
    #[cfg(not(unix))]
    {
        Ok(async { Ok(tokio::signal::ctrl_c().await?) })
    }
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
                .expect("install SIGTERM handler");
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
