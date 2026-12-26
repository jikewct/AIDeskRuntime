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
            use std::ffi::OsString;
            let mut args: Vec<OsString> = vec![
                "view".into(),
                endpoint_id.into(),
                "--key".into(),
                client.identity().key_path.as_os_str().to_owned(),
                format!("--name={name}").into(),
            ];
            for addr in self.addr {
                args.extend(["--addr".into(), addr.to_string().into()]);
            }
            for (enabled, flag) in [
                (self.view_only, "--view-only"),
                (self.no_public, "--no-public"),
            ] {
                if enabled {
                    args.push(flag.into());
                }
            }
            for (flag, value) in [
                ("--display", self.display),
                ("--fps", self.fps.map(|v| v.to_string())),
                ("--mbps", self.mbps.map(|v| v.to_string())),
                ("--seconds", self.seconds.map(|v| v.to_string())),
            ] {
                if let Some(value) = value {
                    args.extend([flag.into(), value.into()]);
                }
            }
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
            let command = aidesk_rc::EmbeddedView::try_parse_from(
                std::iter::once(std::ffi::OsString::from("view")).chain(arguments.iter().cloned()),
            )?;
            let client = RuntimeClient::from_key(command.key()?.to_owned())?;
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
