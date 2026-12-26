use std::path::PathBuf;

#[cfg(feature = "desktop")]
pub use remote_control::embedded::EmbeddedView;
pub use remote_control::embedded::{
    CpCliOpts as CopyOptions, ExecCliOpts as ExecOptions, GuiReq as GuiRequest, ShellKind,
};

pub struct ShotOptions {
    pub out: Option<PathBuf>,
    pub hwnd: u64,
    pub monitor: Option<u8>,
    pub region: Option<String>,
    pub max_width: u32,
    pub vdisplay: bool,
    pub format: Option<String>,
    pub quality: u8,
    pub json: bool,
}
