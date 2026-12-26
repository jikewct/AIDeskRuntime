use crate::command::CommandClient;
use aidesk_rc::{GuiRequest, ShotOptions};
use anyhow::Result;
use clap::{Subcommand, ValueEnum};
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

    pub(crate) fn run(self, client: CommandClient, endpoint_id: &str) -> Result<i32> {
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

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Subcommand)]
pub(crate) enum UiAction {
    Tree {
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        #[arg(long, default_value_t = 6)]
        max_depth: usize,
        #[arg(long, default_value_t = 120)]
        max_nodes: usize,
    },
    Invoke {
        #[arg(long)]
        hwnd: u64,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long, default_value = "")]
        auto_id: String,
        #[arg(long, default_value = "")]
        control_type: String,
    },
    SetValue {
        #[arg(long)]
        hwnd: u64,
        #[arg(long, default_value = "")]
        name: String,
        #[arg(long, default_value = "")]
        auto_id: String,
        value: String,
    },
    Click {
        #[arg(allow_hyphen_values = true)]
        x: i32,
        #[arg(allow_hyphen_values = true)]
        y: i32,
        #[arg(long, value_enum, default_value = "left")]
        button: Button,
        #[arg(long)]
        double: bool,
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        #[arg(long)]
        bg: bool,
        #[arg(long)]
        vdisplay: bool,
    },
    Type {
        text: String,
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        #[arg(long)]
        enter: bool,
        #[arg(long)]
        vdisplay: bool,
        #[arg(long)]
        raw_keys: bool,
    },
    Key {
        combo: String,
        #[arg(long, default_value_t = 0)]
        hwnd: u64,
        #[arg(long)]
        vdisplay: bool,
    },
    Scroll {
        #[arg(allow_hyphen_values = true)]
        x: i32,
        #[arg(allow_hyphen_values = true)]
        y: i32,
        #[arg(allow_hyphen_values = true)]
        delta: i16,
        #[arg(long)]
        horizontal: bool,
    },
    Focus {
        hwnd: u64,
        #[arg(long)]
        vdisplay: bool,
    },
}

impl UiAction {
    fn into_request(self) -> GuiRequest {
        match self {
            Self::Tree {
                hwnd,
                max_depth,
                max_nodes,
            } => GuiRequest::UiTree {
                hwnd,
                max_depth,
                max_nodes,
            },
            Self::Invoke {
                hwnd,
                name,
                auto_id,
                control_type,
            } => GuiRequest::UiInvoke {
                hwnd,
                name,
                auto_id,
                control_type,
            },
            Self::SetValue {
                hwnd,
                name,
                auto_id,
                value,
            } => GuiRequest::UiSetValue {
                hwnd,
                name,
                auto_id,
                value,
            },
            Self::Click {
                x,
                y,
                button,
                double,
                hwnd,
                bg,
                vdisplay,
            } => GuiRequest::UiClick {
                x,
                y,
                button: match button {
                    Button::Left => 0,
                    Button::Right => 1,
                    Button::Middle => 2,
                },
                double,
                hwnd,
                bg,
                vdisplay,
            },
            Self::Type {
                text,
                hwnd,
                enter,
                vdisplay,
                raw_keys,
            } => GuiRequest::UiType {
                text,
                hwnd,
                enter,
                vdisplay,
                raw_keys,
            },
            Self::Key {
                combo,
                hwnd,
                vdisplay,
            } => GuiRequest::UiKey {
                combo,
                hwnd,
                vdisplay,
            },
            Self::Scroll {
                x,
                y,
                delta,
                horizontal,
            } => GuiRequest::UiScroll {
                x,
                y,
                delta,
                horizontal,
            },
            Self::Focus { hwnd, vdisplay } => GuiRequest::UiFocus { hwnd, vdisplay },
        }
    }
}
