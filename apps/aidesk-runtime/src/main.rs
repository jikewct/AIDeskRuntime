use aidesk_device::{AuthClient, ClientConfig, DeviceMetadata, DeviceService, KeyringSessionStore};
use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use host::Host;
use std::{path::PathBuf, sync::Arc};

mod command;
mod copy;
mod desktop;
mod device_api;
mod heartbeat;
mod host;
mod ipc;
mod lobby;
mod terminal;
mod view;

#[derive(Parser)]
#[command(about = "AIDesk device client and communication host")]
struct Cli {
    #[arg(
        long,
        env = "AIDESK_SERVER_URL",
        default_value = "http://127.0.0.1:8080"
    )]
    server: String,
    /// Connect directly instead of using HTTP_PROXY / HTTPS_PROXY / ALL_PROXY.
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
    let mut config = ClientConfig::new(cli.server);
    config.use_proxy_env = !cli.no_proxy;
    let client = AuthClient::new(config)?;
    if matches!(
        &cli.command,
        Command::RegisterAccount { .. } | Command::Login { .. }
    ) {
        eprintln!("Account server: {}", client.server_origin());
    }
    let mut service = match cli.data_dir {
        Some(data_dir) => {
            DeviceService::with_data_dir(client, Arc::new(KeyringSessionStore), data_dir)
        }
        None => DeviceService::new(client, Arc::new(KeyringSessionStore)),
    };
    let local_identity = service.prepare_local_identity().await?;
    match cli.command {
        Command::Identity => println!("{}", serde_json::to_string_pretty(&local_identity)?),
        Command::Host { allow } => {
            let shutdown = host_shutdown_signal()?;
            let rc =
                Host::start_with_allowed(Arc::new(device_api::DeviceApi::new(service)?), &allow)
                    .await?;
            eprintln!("AIDesk host ready: {} (Ctrl-C to stop)", rc.endpoint_id());
            let result = shutdown.await;
            rc.stop().await;
            result?;
        }
        Command::RegisterAccount { username } => {
            let password = rpassword::prompt_password("Account password (12-128 characters): ")?;
            let user = service.register_account(&username, &password).await?;
            println!("{}", serde_json::to_string_pretty(&user)?);
        }
        Command::Login { username } => {
            let password = rpassword::prompt_password("Account password: ")?;
            let user = service.login(&username, &password).await?;
            println!("{}", serde_json::to_string_pretty(&user)?);
        }
        Command::Logout => service.logout().await?,
        command => {
            ensure!(
                service.restore_session().await?,
                "Login is required; run login first"
            );
            let output = match command {
                Command::Me => serde_json::to_value(service.me().await?)?,
                Command::Devices => serde_json::to_value(service.refresh_devices().await?)?,
                Command::Heartbeat { device_code, once } => {
                    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
                    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    loop {
                        tokio::select! {
                            _ = shutdown_signal() => break,
                            _ = interval.tick() => {
                                match service.heartbeat(&device_code).await {
                                    Ok(device) => println!("{}", serde_json::to_string(&device)?),
                                    Err(error) => {
                                        let retry = matches!(&error, aidesk_device::Error::Transport(_) | aidesk_device::Error::Api { status: 429 | 500..=599, .. });
                                        if once || !retry { return Err(error.into()); }
                                        eprintln!("Heartbeat failed; retrying in 30 seconds: {error}");
                                    }
                                }
                                if once { break; }
                            }
                        }
                    }
                    serde_json::Value::Null
                }
                Command::RegisterDevice { name, platform } => {
                    let metadata = DeviceMetadata {
                        name,
                        platform,
                        runtime_version: env!("CARGO_PKG_VERSION").into(),
                    };
                    serde_json::to_value(service.register_local_device(&metadata).await?)?
                }
                Command::ShowDevice { device_code } => {
                    serde_json::to_value(service.device(&device_code).await?)?
                }
                Command::RenameDevice { device_code, name } => {
                    serde_json::to_value(service.rename_device(&device_code, &name).await?)?
                }
                Command::UnbindDevice { device_code } => {
                    service.unbind_device(&device_code).await?;
                    serde_json::Value::Null
                }
                Command::RegisterAccount { .. }
                | Command::Login { .. }
                | Command::Logout
                | Command::Host { .. }
                | Command::Exec(_)
                | Command::Shell { .. }
                | Command::Cp(_)
                | Command::Desktop(_)
                | Command::View(_)
                | Command::Lobby
                | Command::Identity => {
                    unreachable!()
                }
                #[cfg(feature = "desktop")]
                Command::RcView { .. } | Command::RcShell { .. } | Command::AudioAgent => {
                    unreachable!()
                }
                #[cfg(all(feature = "desktop", target_os = "macos"))]
                Command::PrivacyCover { .. } => unreachable!(),
            };
            if !output.is_null() {
                println!("{}", serde_json::to_string_pretty(&output)?);
            }
        }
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
