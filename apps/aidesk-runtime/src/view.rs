use aidesk_runtime::RuntimeClient;
use anyhow::Result;
use clap::Args;
use std::{net::SocketAddr, path::PathBuf};

#[derive(Args)]
pub(crate) struct ViewArgs {
    pub(crate) device_code: String,
    /// Watch without sending keyboard or pointer input; use for same-Mac tests.
    #[arg(long)]
    view_only: bool,
    /// Direct address of the host (repeatable).
    #[arg(long)]
    addr: Vec<SocketAddr>,
    /// Disable public relay fallback.
    #[arg(long)]
    no_public: bool,
    #[arg(long)]
    display: Option<String>,
    #[arg(long)]
    fps: Option<u8>,
    #[arg(long)]
    mbps: Option<f64>,
    /// Close automatically after N seconds (for verification).
    #[arg(long)]
    seconds: Option<u64>,
    #[arg(long, hide = true)]
    csv: Option<PathBuf>,
    #[arg(long, hide = true)]
    script: Option<PathBuf>,
}

impl ViewArgs {
    pub(crate) fn run(self, client: RuntimeClient, endpoint_id: &str, name: &str) -> Result<i32> {
        #[cfg(not(feature = "desktop"))]
        {
            let _ = (self, client, endpoint_id, name);
            anyhow::bail!(
                "view requires a desktop build: cargo build -p aidesk-runtime --features desktop --locked"
            );
        }
        #[cfg(feature = "desktop")]
        {
            use clap::Parser;
            let options = aidesk_runtime::ViewOptions {
                view_only: self.view_only,
                addr: self.addr,
                no_public: self.no_public,
                display: self.display,
                fps: self.fps,
                mbps: self.mbps,
                seconds: self.seconds,
                ..Default::default()
            };
            let mut args = vec![std::ffi::OsString::from("view")];
            args.extend(options.arguments(endpoint_id, name, &client.identity().key_path));
            for (flag, path) in [("--csv", self.csv), ("--script", self.script)] {
                if let Some(path) = path {
                    args.extend([flag.into(), path.into_os_string()]);
                }
            }
            client.view(aidesk_rc::EmbeddedView::try_parse_from(args)?)?;
            Ok(0)
        }
    }
}

#[cfg(feature = "desktop")]
pub(crate) fn run_internal(command: &crate::Command) -> Option<Result<i32>> {
    use clap::Parser;
    match command {
        crate::Command::RcView { arguments } => Some((|| {
            let managed = arguments.first().is_some_and(|a| a == "--managed");
            let arguments = &arguments[usize::from(managed)..];
            let command = aidesk_rc::EmbeddedView::try_parse_from(
                std::iter::once(std::ffi::OsString::from("view")).chain(arguments.iter().cloned()),
            )?;
            anyhow::ensure!(
                !managed || !command.uses_stdin(),
                "managed viewer reserves stdin for parent lifetime"
            );
            let client = RuntimeClient::from_key(command.key()?.to_owned())?;
            if managed {
                aidesk_rc::embedded::watch_viewer_parent()?;
            }
            client.view(command)?;
            Ok(0)
        })()),
        crate::Command::RcShell { key, endpoint_id } => {
            Some(RuntimeClient::from_key(key.clone()).and_then(|client| client.shell(endpoint_id)))
        }
        crate::Command::AudioAgent => Some(aidesk_rc::audio_agent().map(|()| 0)),
        #[cfg(target_os = "macos")]
        crate::Command::PrivacyCover { name } => Some(aidesk_rc::privacy_cover(name).map(|()| 0)),
        _ => None,
    }
}
