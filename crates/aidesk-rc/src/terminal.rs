use aidesk_device::LocalDeviceInfo;
use anyhow::Result;
use std::{path::PathBuf, sync::Arc};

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

pub struct CommandClient {
    key: PathBuf,
    ipc: super::ipc::Client,
}

impl CommandClient {
    #[cfg(feature = "desktop")]
    pub fn key_path(&self) -> &std::path::Path {
        &self.key
    }

    #[cfg(feature = "desktop")]
    pub fn from_key(key: PathBuf) -> Result<Self> {
        let identity = aidesk_device::DeviceIdentity::load(&key)?;
        Self::new(&LocalDeviceInfo {
            key_path: key,
            endpoint_id: identity.endpoint_id(),
        })
    }

    pub fn new(identity: &LocalDeviceInfo) -> Result<Self> {
        Ok(Self {
            key: identity.key_path.clone(),
            ipc: super::ipc::Client::load(&identity.key_path, &identity.endpoint_id)?,
        })
    }

    /// Call outside a Tokio runtime; rc owns the command's runtime and stdio.
    pub fn exec(self, endpoint_id: &str, command: &str, options: ExecOptions) -> Result<i32> {
        let endpoint_id = endpoint_id.parse::<remote_control::embedded::EndpointId>()?;
        let ipc = self.ipc;
        remote_control::embedded::exec(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            &endpoint_id.to_string(),
            command,
            options,
        )
    }

    /// Call from the terminal's main thread, outside a Tokio runtime.
    pub fn shell(self, endpoint_id: &str) -> Result<i32> {
        let endpoint_id = endpoint_id.parse::<remote_control::embedded::EndpointId>()?;
        let ipc = self.ipc;
        remote_control::embedded::shell(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            &endpoint_id.to_string(),
        )
    }

    pub fn copy(self, from: &str, to: &str, options: CopyOptions) -> Result<()> {
        let ipc = self.ipc;
        remote_control::embedded::copy(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            from,
            to,
            options,
        )
    }

    pub fn windows(
        self,
        endpoint_id: &str,
        filter: Option<&str>,
        wait: f64,
        json: bool,
    ) -> Result<()> {
        let endpoint_id = endpoint_id.parse::<remote_control::embedded::EndpointId>()?;
        let ipc = self.ipc;
        remote_control::embedded::windows(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            &endpoint_id.to_string(),
            filter,
            wait,
            json,
        )
    }

    pub fn shot(self, endpoint_id: &str, options: ShotOptions) -> Result<()> {
        let endpoint_id = endpoint_id.parse::<remote_control::embedded::EndpointId>()?;
        let ipc = self.ipc;
        remote_control::embedded::shot(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            &endpoint_id.to_string(),
            options.out,
            options.hwnd,
            options.monitor,
            options.region.as_deref(),
            options.max_width,
            options.vdisplay,
            options.format.as_deref(),
            options.quality,
            options.json,
        )
    }

    pub fn ui(self, endpoint_id: &str, action: GuiRequest, json: bool) -> Result<()> {
        let endpoint_id = endpoint_id.parse::<remote_control::embedded::EndpointId>()?;
        let ipc = self.ipc;
        remote_control::embedded::ui(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            &endpoint_id.to_string(),
            action,
            json,
        )
    }

    #[cfg(feature = "desktop")]
    pub fn view(self, command: EmbeddedView) -> Result<()> {
        anyhow::ensure!(
            command.key()? == self.key,
            "viewer key does not match the local node identity"
        );
        let ipc = self.ipc;
        command.run(Arc::new(move |request| ipc.request(request)))
    }
}
