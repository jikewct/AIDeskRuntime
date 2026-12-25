use aidesk_device::LocalDeviceInfo;
use anyhow::Result;
use std::{path::PathBuf, sync::Arc};

pub use remote_control::embedded::{ExecCliOpts as ExecOptions, ShellKind};

pub struct CommandClient {
    key: PathBuf,
    ipc: super::ipc::Client,
}

impl CommandClient {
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
}
