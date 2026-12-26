//! Resolve account device codes once, then let rc own the caller's thread and stdio.
use crate::{copy, desktop, terminal, view};
use aidesk_runtime::RuntimeClient;
use anyhow::{Result, ensure};
use std::path::Path;

#[derive(clap::Subcommand)]
pub enum Remote {
    /// Run a command on a device belonging to the current account.
    Exec(terminal::ExecArgs),
    /// Open an interactive remote shell in this terminal.
    Shell { device_code: String },
    /// Copy between a local path and device_code:path.
    Cp(copy::CopyArgs),
    #[command(subcommand)]
    Desktop(desktop::DesktopCommand),
    /// Open the remote desktop in a native window (requires a desktop build).
    View(view::ViewArgs),
}

impl Remote {
    pub fn run(self, data_dir: Option<&Path>, runtime: tokio::runtime::Runtime) -> Result<i32> {
        let resolve = |code: &str| {
            ensure!(
                code.len() == 10 && code.bytes().all(|b| b.is_ascii_digit()),
                "device code must contain exactly 10 digits"
            );
            let target = runtime.block_on(async {
                let client = RuntimeClient::connect(data_dir).await?;
                let device = client.remote().resolve(code).await?;
                Ok::<_, anyhow::Error>((client, device))
            });
            drop(runtime);
            target
        };
        match self {
            Self::Exec(args) => {
                let (code, command, options) = args.parse()?;
                let (client, device) = resolve(&code)?;
                client.exec(&device.endpoint_id, &command, options)
            }
            Self::Shell { device_code } => {
                let (client, device) = resolve(&device_code)?;
                client.shell(&device.endpoint_id)
            }
            Self::Cp(args) => {
                let (code, path, upload) = args.remote()?;
                let (client, device) = resolve(code)?;
                let remote = format!("{}:{path}", device.endpoint_id);
                args.run(client, remote, upload)
            }
            Self::Desktop(args) => {
                let (client, device) = resolve(args.device_code())?;
                args.run(client, &device.endpoint_id)
            }
            Self::View(args) => {
                let (client, device) = resolve(&args.device_code)?;
                args.run(client, &device.endpoint_id, &device.name)
            }
        }
    }
}
