use super::RemoteService;
use crate::{MonitorInfo, UiNodeInfo, WindowInfo};
use aidesk_rc::GuiRequest;
use anyhow::{Result, ensure};
use clap::{Subcommand, ValueEnum};
use serde::Deserialize;

#[derive(Clone, Copy, ValueEnum)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Subcommand)]
pub enum UiAction {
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
    pub fn into_request(self) -> GuiRequest {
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

#[derive(Debug, Deserialize)]
pub struct WindowList {
    pub monitors: Vec<MonitorInfo>,
    pub windows: Vec<WindowInfo>,
}

pub struct ScreenshotOptions {
    pub hwnd: Option<u64>,
    pub monitor: Option<u8>,
    pub region: Option<[i32; 4]>,
    pub max_width: u32,
    pub vdisplay: bool,
    pub format: Option<String>,
    pub quality: u8,
}

impl Default for ScreenshotOptions {
    fn default() -> Self {
        Self {
            hwnd: None,
            monitor: None,
            region: None,
            max_width: 1280,
            vdisplay: false,
            format: None,
            quality: 82,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Screenshot {
    #[serde(skip)]
    pub bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub format: String,
}

#[derive(Debug)]
pub enum UiResult {
    Tree(Vec<UiNodeInfo>),
    Done,
}

impl UiAction {
    pub fn tree(hwnd: Option<u64>) -> Self {
        Self::Tree {
            hwnd: hwnd.unwrap_or_default(),
            max_depth: 6,
            max_nodes: 120,
        }
    }
}

impl RemoteService<'_> {
    async fn gui(&self, code: &str, action: GuiRequest) -> Result<(serde_json::Value, Vec<u8>)> {
        self.run(code, move |key, request, id, _| {
            aidesk_rc::embedded::gui(&key, request, id, action)
        })
        .await
    }

    pub async fn windows(
        &self,
        device_code: &str,
        filter: Option<&str>,
        wait_secs: f64,
    ) -> Result<WindowList> {
        ensure!(
            wait_secs.is_finite() && wait_secs >= 0.0,
            "invalid window wait time"
        );
        let (value, _) = self
            .gui(
                device_code,
                GuiRequest::Windows {
                    filter: filter.unwrap_or_default().to_owned(),
                    wait_ms: (wait_secs.min(30.0) * 1000.0) as u32,
                },
            )
            .await?;
        Ok(serde_json::from_value(value)?)
    }

    pub async fn screenshot(
        &self,
        device_code: &str,
        options: ScreenshotOptions,
    ) -> Result<Screenshot> {
        let ScreenshotOptions {
            hwnd,
            monitor,
            region,
            max_width,
            vdisplay,
            format,
            quality,
        } = options;
        let format = format.unwrap_or_else(|| "jpg".into()).to_ascii_lowercase();
        ensure!(
            matches!(format.as_str(), "png" | "jpg"),
            "expected png or jpg"
        );
        ensure!((10..=100).contains(&quality), "quality must be 10..=100");
        if let Some([x, y, w, h]) = region {
            ensure!(
                w > 0 && h > 0 && x.checked_add(w).is_some() && y.checked_add(h).is_some(),
                "invalid screenshot region"
            );
        }
        let (value, bytes) = self
            .gui(
                device_code,
                GuiRequest::Shot {
                    hwnd: hwnd.unwrap_or_default(),
                    monitor,
                    region,
                    max_width,
                    vdisplay,
                    format,
                    quality,
                },
            )
            .await?;
        let mut shot: Screenshot = serde_json::from_value(value)?;
        ensure!(
            shot.width > 0
                && shot.height > 0
                && !bytes.is_empty()
                && matches!(shot.format.as_str(), "jpg" | "png"),
            "invalid screenshot response"
        );
        shot.bytes = bytes;
        Ok(shot)
    }

    /// Dispatch once. A lost reply does not imply that an action was not performed.
    pub async fn ui_action(&self, device_code: &str, action: UiAction) -> Result<UiResult> {
        let limits = match &action {
            UiAction::Tree {
                max_depth,
                max_nodes,
                ..
            } => {
                ensure!(
                    (1..=16).contains(max_depth) && (1..=400).contains(max_nodes),
                    "tree limits out of range"
                );
                Some((*max_depth, *max_nodes))
            }
            _ => None,
        };
        let (mut value, _) = self.gui(device_code, action.into_request()).await?;
        if let Some((depth, count)) = limits {
            let nodes: Vec<UiNodeInfo> = serde_json::from_value(value["nodes"].take())?;
            ensure!(
                nodes.len() <= count && nodes.iter().all(|n| n.depth <= depth),
                "tree exceeded requested limits"
            );
            Ok(UiResult::Tree(nodes))
        } else {
            Ok(UiResult::Done)
        }
    }
}
