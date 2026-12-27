use aidesk_device::{
    AuthClient, ClientConfig, DeviceService, FileSessionStore, KeyringSessionStore, SessionStore,
};
use aidesk_runtime::{Host, RuntimeClient};
use anyhow::Result;
use clap::{Parser, Subcommand};
use remote::Remote;
use std::{path::PathBuf, sync::Arc};

mod ai;
mod copy;
mod desktop;
#[cfg(feature = "desktop")]
mod desktop_bridge;
mod project;
mod remote;
mod terminal;
mod view;

#[derive(Parser)]
#[command(about = "AIDesk device client and communication host")]
struct Cli {
    /// Account server for a new host. Business commands use the running Host's configuration.
    #[arg(
        long,
        env = "AIDESK_SERVER_URL",
        default_value = "http://127.0.0.1:8080"
    )]
    server: String,
    /// Disable proxy environment variables when starting a host.
    #[arg(long, global = true)]
    no_proxy: bool,
    /// Local device data directory; defaults to ~/.aidesk/aidesk.
    #[arg(long, env = "AIDESK_DATA_DIR", global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum SessionBackend {
    File,
    Keyring,
}

#[derive(Subcommand)]
enum Command {
    /// Send messages, read events and cancel AI turns.
    Ai(ai::Args),
    /// Manage projects and their AI sessions on one device.
    Project(project::Args),
    RegisterAccount {
        #[arg(long)]
        username: String,
    },
    Login {
        /// Prompt for the username on an interactive terminal if omitted.
        #[arg(long)]
        username: Option<String>,
    },
    Me,
    Logout,
    Devices,
    /// Initialize or show this Runtime's persistent device identity (no login required).
    Identity,
    /// Run the node. Verified same-account devices automatically receive full access.
    Host {
        /// Store sessions as plaintext under data-dir or use the OS keyring.
        #[arg(long, value_enum, default_value = "file")]
        session_store: SessionBackend,
        /// Persistently authorize this controller endpoint ID (repeatable).
        #[arg(long)]
        allow: Vec<String>,
        /// Grant this endpoint access to all projects and AI session summaries for this run (repeatable).
        #[arg(long)]
        allow_projects: Vec<String>,
        /// Grant this endpoint AI transcript and turn access (also requires --allow-projects).
        #[arg(long)]
        allow_ai: Vec<String>,
    },
    /// Check the local Host over IPC without contacting the account server.
    HostStatus,
    /// Read the last known node, account and heartbeat state.
    Status,
    /// Stop the Host for this data directory and wait for IPC cleanup.
    HostStop,
    #[command(flatten)]
    Remote(Remote),
    /// Open the native lobby and tray (requires a desktop build and a running host).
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
    /// Send one immediate heartbeat for this host.
    Heartbeat,
    /// Obtain this host's stable device code without signing in.
    DeviceCode,
    /// Bind this host to the current account.
    BindDevice,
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
        Command::Lobby | Command::Remote(Remote::View(_)) | Command::RcView { .. }
    ) {
        desktop_bridge::install()?;
    }
    #[cfg(feature = "desktop")]
    if let Some(result) = view::run_internal(&cli.command) {
        exit_command(result);
    }
    #[cfg(not(feature = "desktop"))]
    if matches!(&cli.command, Command::Remote(Remote::View(_))) {
        anyhow::bail!(
            "view requires a desktop build: cargo build -p aidesk-runtime --features desktop --locked"
        );
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match cli.command {
        Command::Lobby => {
            #[cfg(not(feature = "desktop"))]
            anyhow::bail!(
                "lobby requires a desktop build: cargo build -p aidesk-runtime --features desktop --locked"
            );
            #[cfg(feature = "desktop")]
            {
                let client = runtime.block_on(RuntimeClient::connect(cli.data_dir.as_deref()))?;
                aidesk_runtime::lobby::run(&runtime, client)
            }
        }
        Command::Remote(command) => exit_command(command.run(cli.data_dir.as_deref(), runtime)),
        Command::HostStop => runtime.block_on(stop_host(cli.data_dir)),
        Command::Host {
            allow,
            allow_projects,
            allow_ai,
            session_store,
        } => {
            let run = move || {
                runtime.block_on(run_host(
                    cli.server,
                    cli.no_proxy,
                    cli.data_dir,
                    allow,
                    allow_projects,
                    allow_ai,
                    session_store,
                ))
            };
            #[cfg(feature = "desktop")]
            return aidesk_rc::host_process(run);
            #[cfg(not(feature = "desktop"))]
            run()
        }
        Command::Identity => {
            let dir = aidesk_device::resolve_data_dir(cli.data_dir.as_deref())?;
            let key_path = std::path::absolute(dir.join("device.key"))?;
            let identity = aidesk_device::DeviceIdentity::load_or_create(&key_path)?;
            print_json(aidesk_device::LocalDeviceInfo {
                key_path,
                endpoint_id: identity.endpoint_id(),
            })
        }
        _ => runtime.block_on(run_account(cli)),
    }
}

fn exit_command(result: Result<i32>) -> ! {
    std::process::exit(result.unwrap_or_else(|error| {
        eprintln!("{error:#}");
        255
    }))
}

async fn run_host(
    server: String,
    no_proxy: bool,
    data_dir: Option<PathBuf>,
    allow: Vec<String>,
    allow_projects: Vec<String>,
    allow_ai: Vec<String>,
    session_store: SessionBackend,
) -> Result<()> {
    let mut config = ClientConfig::new(server);
    config.use_proxy_env = !no_proxy;
    let client = AuthClient::new(config)?;
    let dir = aidesk_device::resolve_data_dir(data_dir.as_deref())?;
    let store: Arc<dyn SessionStore> = match session_store {
        SessionBackend::File => Arc::new(FileSessionStore::new(&dir)),
        SessionBackend::Keyring => Arc::new(KeyringSessionStore),
    };
    let service = DeviceService::with_data_dir(client, store, dir).await?;
    let shutdown = host_shutdown_signal()?;
    let host = Host::start_with_ai(service, &allow, &allow_projects, &allow_ai).await?;
    eprintln!("AIDesk host ready: {} (Ctrl-C to stop)", host.endpoint_id());
    let result = tokio::select! {
        result = shutdown => result,
        _ = host.stop_requested() => Ok(()),
    };
    host.stop().await;
    result
}

async fn stop_host(data_dir: Option<PathBuf>) -> Result<()> {
    let dir = aidesk_device::resolve_data_dir(data_dir.as_deref())?;
    let descriptor = dir.join("node-ipc.json");
    if !descriptor.try_exists()? {
        return Ok(());
    }
    let client = RuntimeClient::connect(Some(&dir)).await?;
    client.request_stop().await?;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    // IPC drains before rc releases the device lock. Wait for both so a
    // subsequent start can immediately reuse the same identity.
    let lock = dir.join("device.key.online");
    while descriptor.try_exists()? || node_locked(&lock)? {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "Host shutdown timed out"
        );
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Ok(())
}

fn node_locked(path: &std::path::Path) -> Result<bool> {
    let file = match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        #[cfg(windows)]
        Err(e) if e.raw_os_error() == Some(32) => return Ok(true), // sharing violation
        Err(e) => return Err(e.into()),
    };
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

async fn run_account(cli: Cli) -> Result<()> {
    let host = RuntimeClient::connect(cli.data_dir.as_deref()).await?;
    let password = || {
        eprintln!("Account server (Host): {}", host.server_origin());
        rpassword::prompt_password("Account password (12-128 characters): ")
    };
    match cli.command {
        Command::Project(args) => args.run(&host).await,
        Command::Ai(args) => args.run(&host).await,
        Command::RegisterAccount { username } => {
            print_json(host.register(&username, &password()?).await?)
        }
        Command::Login { username } => {
            use std::io::{IsTerminal, Write};
            let username = match username {
                Some(name) => name,
                None => {
                    let input = std::io::stdin();
                    anyhow::ensure!(input.is_terminal(), "provide --username to log in");
                    eprint!("Username: ");
                    std::io::stderr().flush()?;
                    let mut line = String::new();
                    input.read_line(&mut line)?;
                    line.trim().to_owned()
                }
            };
            anyhow::ensure!(!username.trim().is_empty(), "username is required");
            print_json(host.login(&username, &password()?).await?)
        }
        Command::Logout => host.logout().await,
        Command::Status => print_json(host.status().await?),
        Command::HostStatus => print_json(host.info().await?),
        Command::Me => print_json(host.me().await?),
        Command::Devices => print_json(host.list_devices().await?),
        Command::DeviceCode => {
            print_json(serde_json::json!({"device_code":host.get_device_code().await?}))
        }
        Command::BindDevice => print_json(host.bind_device().await?),
        Command::ShowDevice { device_code } => print_json(host.device(&device_code).await?),
        Command::RenameDevice { device_code, name } => {
            print_json(host.rename_device(&device_code, &name).await?)
        }
        Command::UnbindDevice { device_code } => host.unbind_device(&device_code).await,
        Command::Heartbeat => print_json(host.heartbeat().await?),
        _ => unreachable!("non-account commands are dispatched before account requests"),
    }
}

fn print_json(value: impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(&value)?);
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
