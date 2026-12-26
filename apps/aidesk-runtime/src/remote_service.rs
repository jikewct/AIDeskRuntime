//! Account device codes are resolved afresh for each operation.
use crate::{ExecResult, RuntimeClient, ShellKind};
use anyhow::{Result, ensure};

pub struct RemoteService<'a> {
    client: &'a RuntimeClient,
}

pub struct RemoteTarget {
    pub device_code: String,
    pub endpoint_id: String,
    pub name: String,
}

pub struct ExecOptions {
    pub cwd: Option<String>,
    pub shell: ShellKind,
    pub timeout_secs: u64,
    pub admin: bool,
    /// Bytes retained per stream, excluding the truncation notice. Zero is unlimited.
    pub max_output: usize,
}

impl Default for ExecOptions {
    fn default() -> Self {
        let defaults = aidesk_rc::ExecOptions::default();
        Self {
            cwd: defaults.cwd,
            shell: defaults.shell,
            timeout_secs: defaults.timeout_secs,
            admin: false,
            max_output: 1024 * 1024,
        }
    }
}

impl RuntimeClient {
    pub fn remote(&self) -> RemoteService<'_> {
        RemoteService { client: self }
    }
}

impl RemoteService<'_> {
    async fn device(&self, device_code: &str) -> Result<aidesk_device::Device> {
        let device = self.client.device(device_code).await?;
        ensure!(device.device_code == device_code, "unexpected device code");
        Ok(device)
    }

    pub async fn resolve(&self, device_code: &str) -> Result<RemoteTarget> {
        let device = self.device(device_code).await?;
        Ok(RemoteTarget {
            device_code: device.device_code,
            endpoint_id: device.endpoint_id,
            name: device.name,
        })
    }

    /// Run in the foreground. A remote nonzero exit or timeout is a completed result.
    pub async fn exec(
        &self,
        device_code: &str,
        command: &str,
        options: ExecOptions,
    ) -> Result<ExecResult> {
        ensure!(!command.trim().is_empty(), "command is empty");
        let command = command.to_owned();
        let options = aidesk_rc::ExecOptions {
            cwd: options.cwd,
            shell: options.shell,
            timeout_secs: options.timeout_secs,
            admin: options.admin,
            max_output: options.max_output,
            ..Default::default()
        };
        self.run(device_code, move |key, request, endpoint, _| {
            aidesk_rc::embedded::capture_exec(&key, request, endpoint, &command, options)
        })
        .await
    }

    async fn run<T: Send + 'static>(
        &self,
        code: &str,
        action: impl FnOnce(
            std::path::PathBuf,
            aidesk_rc::embedded::NodeRequest,
            aidesk_rc::embedded::EndpointId,
            String,
        ) -> Result<T>
        + Send
        + 'static,
    ) -> Result<T> {
        let device = self.device(code).await?;
        let endpoint = device.endpoint_id.parse()?;
        let request = self.client.node_request();
        let key = self.client.identity().key_path.clone();
        tokio::task::spawn_blocking(move || action(key, request, endpoint, device.platform)).await?
    }

    /// Owns this process's terminal until the peer exits or disconnects.
    pub async fn shell(&self, device_code: &str) -> Result<i32> {
        use std::io::IsTerminal;
        ensure!(
            std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
            "shell requires an interactive terminal"
        );
        self.run(device_code, |key, request, id, _| {
            aidesk_rc::embedded::shell(&key, request, &id.to_string())
        })
        .await
    }
}

mod gui;
mod transfer;
pub use gui::{Button, Screenshot, ScreenshotOptions, UiAction, UiResult, WindowList};
pub use transfer::CopyResult;
#[cfg(feature = "desktop")]
mod viewer;
#[cfg(feature = "desktop")]
pub use viewer::{SessionEvent, SessionHandle, ViewOptions};
