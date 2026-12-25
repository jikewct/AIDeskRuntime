use aidesk_device::{AuthClient, ClientConfig, DeviceMetadata, DeviceService, KeyringSessionStore};
use anyhow::{Result, ensure};
use clap::{Parser, Subcommand};
use std::{path::PathBuf, sync::Arc};

#[derive(Parser)]
#[command(about = "AIDesk device client; networking Node startup is not yet wired")]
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

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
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
                | Command::Identity => {
                    unreachable!()
                }
            };
            if !output.is_null() {
                println!("{}", serde_json::to_string_pretty(&output)?);
            }
        }
    }
    Ok(())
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
