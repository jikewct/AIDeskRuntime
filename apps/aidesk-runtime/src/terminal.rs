use crate::command::CommandClient;
use aidesk_device::{AuthClient, ClientConfig, DeviceService, KeyringSessionStore};
use aidesk_rc::{ExecOptions, ShellKind};
use anyhow::{Result, bail, ensure};
use clap::Args;
use std::{path::PathBuf, sync::Arc};

use crate::{Cli, Command};

#[derive(Args)]
pub(crate) struct ExecArgs {
    device_code: String,
    #[arg(long)]
    cwd: Option<String>,
    #[arg(long, default_value = "default")]
    shell: String,
    /// Read the script from stdin.
    #[arg(long, conflicts_with = "file")]
    stdin: bool,
    /// Read the script from a UTF-8 file.
    #[arg(short = 'f', long)]
    file: Option<PathBuf>,
    /// Remote timeout in seconds; 0 means unlimited.
    #[arg(long, default_value_t = 120)]
    timeout: u64,
    #[arg(long)]
    detach: bool,
    #[arg(long)]
    admin: bool,
    /// Output limit per stream; 0 means unlimited.
    #[arg(long, default_value_t = 0)]
    max_output: usize,
    #[arg(long)]
    json: bool,
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    command: Vec<String>,
}

pub(crate) struct Prepared {
    client: CommandClient,
    endpoint_id: String,
    name: String,
}

pub(crate) async fn prepare(cli: &Cli) -> Result<Prepared> {
    let code = match &cli.command {
        Command::Exec(args) => {
            ShellKind::parse(&args.shell)?;
            ensure!(
                args.stdin || args.file.is_some() || !args.command.join(" ").trim().is_empty(),
                "provide a command, or pass a script via --stdin / --file"
            );
            &args.device_code
        }
        Command::Shell { device_code } => device_code,
        Command::Cp(args) => args.device_code()?,
        Command::Desktop(args) => args.device_code(),
        Command::View(args) => &args.device_code,
        _ => bail!("not a terminal command"),
    };
    ensure!(
        code.len() == 10 && code.bytes().all(|c| c.is_ascii_digit()),
        "device code must contain exactly 10 digits"
    );
    let mut config = ClientConfig::new(&cli.server);
    config.use_proxy_env = !cli.no_proxy;
    let client = AuthClient::new(config)?;
    let mut devices = match &cli.data_dir {
        Some(path) => DeviceService::with_data_dir(client, Arc::new(KeyringSessionStore), path),
        None => DeviceService::new(client, Arc::new(KeyringSessionStore)),
    };
    let identity = devices.prepare_local_identity().await?;
    let client = tokio::task::spawn_blocking(move || CommandClient::new(&identity)).await??;
    ensure!(
        devices.restore_session().await?,
        "Login is required; run login first"
    );
    let device = devices.device(code).await?;
    Ok(Prepared {
        client,
        endpoint_id: device.endpoint_id,
        name: device.name,
    })
}

pub(crate) fn run(command: Command, prepared: Prepared) -> Result<i32> {
    match command {
        Command::Exec(args) => prepared.client.exec(
            &prepared.endpoint_id,
            &args.command.join(" "),
            ExecOptions {
                cwd: args.cwd,
                shell: ShellKind::parse(&args.shell)?,
                stdin_script: args.stdin,
                script_file: args.file,
                timeout_secs: args.timeout,
                detach: args.detach,
                admin: args.admin,
                max_output: args.max_output,
                json: args.json,
            },
        ),
        Command::Shell { .. } => prepared.client.shell(&prepared.endpoint_id),
        Command::Cp(args) => args.run(prepared.client, &prepared.endpoint_id),
        Command::Desktop(args) => args.run(prepared.client, &prepared.endpoint_id),
        Command::View(args) => args.run(prepared.client, &prepared.endpoint_id, &prepared.name),
        _ => bail!("not a terminal command"),
    }
}
