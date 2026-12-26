use aidesk_rc::ShotOptions;
use aidesk_runtime::{RuntimeClient, UiAction};
use anyhow::Result;
use clap::Subcommand;
use std::path::PathBuf;

#[derive(Subcommand)]
pub(crate) enum DesktopCommand {
    /// List the remote monitors and visible windows.
    Windows {
        device_code: String,
        #[arg(long)]
        filter: Option<String>,
        #[arg(long, default_value_t = 0.0)]
        wait: f64,
        #[arg(long)]
        json: bool,
    },
    /// Save a remote screenshot locally.
    Shot {
        device_code: String,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        #[arg(long)]
        monitor: Option<u8>,
        #[arg(long, allow_hyphen_values = true)]
        region: Option<String>,
        #[arg(long, default_value_t = 1280)]
        max_width: u32,
        #[arg(long)]
        vdisplay: bool,
        #[arg(long, value_parser = ["jpg", "png"])]
        format: Option<String>,
        #[arg(long, default_value_t = 82, value_parser = clap::value_parser!(u8).range(10..=100))]
        quality: u8,
        #[arg(long)]
        json: bool,
    },
    /// Inspect or interact with the remote desktop.
    Ui {
        device_code: String,
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: UiAction,
    },
}

impl DesktopCommand {
    pub(crate) fn device_code(&self) -> &str {
        match self {
            Self::Windows { device_code, .. }
            | Self::Shot { device_code, .. }
            | Self::Ui { device_code, .. } => device_code,
        }
    }

    pub(crate) fn run(self, client: RuntimeClient, endpoint_id: &str) -> Result<i32> {
        match self {
            Self::Windows {
                filter, wait, json, ..
            } => client.windows(endpoint_id, filter.as_deref(), wait, json)?,
            Self::Shot {
                out,
                hwnd,
                monitor,
                region,
                max_width,
                vdisplay,
                format,
                quality,
                json,
                ..
            } => client.shot(
                endpoint_id,
                ShotOptions {
                    out,
                    hwnd,
                    monitor,
                    region,
                    max_width,
                    vdisplay,
                    format,
                    quality,
                    json,
                },
            )?,
            Self::Ui { action, json, .. } => client.ui(endpoint_id, action.into_request(), json)?,
        }
        Ok(0)
    }
}
