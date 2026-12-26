#[cfg(test)]
use aidesk_device::LocalDeviceInfo;
#[cfg(feature = "desktop")]
use aidesk_rc::EmbeddedView;
use aidesk_rc::{CopyOptions, ExecOptions, GuiRequest, ShotOptions};
use anyhow::Result;
use std::{path::PathBuf, sync::Arc};

pub struct CommandClient {
    key: PathBuf,
    ipc: crate::ipc::Client,
}

impl CommandClient {
    #[cfg(feature = "desktop")]
    pub fn key_path(&self) -> &std::path::Path {
        &self.key
    }

    #[cfg(feature = "desktop")]
    pub fn from_key(key: PathBuf) -> Result<Self> {
        Ok(Self::from_runtime(
            crate::runtime_client::RuntimeClient::from_key(key)?,
        ))
    }

    pub(crate) fn from_runtime(client: crate::runtime_client::RuntimeClient) -> Self {
        Self {
            key: client.identity().key_path.clone(),
            ipc: client.transport(),
        }
    }

    #[cfg(test)]
    pub fn new(identity: &LocalDeviceInfo) -> Result<Self> {
        Ok(Self {
            key: identity.key_path.clone(),
            ipc: crate::ipc::Client::load(&identity.key_path, &identity.endpoint_id)?,
        })
    }

    /// Call outside a Tokio runtime; rc owns the command's runtime and stdio.
    pub fn exec(self, endpoint_id: &str, command: &str, options: ExecOptions) -> Result<i32> {
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        let ipc = self.ipc;
        aidesk_rc::embedded::exec(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            &endpoint_id.to_string(),
            command,
            options,
        )
    }

    /// Call from the terminal's main thread, outside a Tokio runtime.
    pub fn shell(self, endpoint_id: &str) -> Result<i32> {
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        let ipc = self.ipc;
        aidesk_rc::embedded::shell(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            &endpoint_id.to_string(),
        )
    }

    pub fn copy(self, from: &str, to: &str, options: CopyOptions) -> Result<()> {
        let ipc = self.ipc;
        aidesk_rc::embedded::copy(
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
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        let ipc = self.ipc;
        aidesk_rc::embedded::windows(
            &self.key,
            Arc::new(move |request| ipc.request(request)),
            &endpoint_id.to_string(),
            filter,
            wait,
            json,
        )
    }

    pub fn shot(self, endpoint_id: &str, options: ShotOptions) -> Result<()> {
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        let ipc = self.ipc;
        aidesk_rc::embedded::shot(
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
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        let ipc = self.ipc;
        aidesk_rc::embedded::ui(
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
