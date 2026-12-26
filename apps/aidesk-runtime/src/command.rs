use crate::RuntimeClient;
#[cfg(feature = "desktop")]
use aidesk_rc::EmbeddedView;
use aidesk_rc::{CopyOptions, ExecOptions, GuiRequest, ShotOptions};
use anyhow::Result;

impl RuntimeClient {
    /// Call outside a Tokio runtime; rc owns the command's runtime and stdio.
    pub fn exec(&self, endpoint_id: &str, command: &str, options: ExecOptions) -> Result<i32> {
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        aidesk_rc::embedded::exec(
            &self.identity().key_path,
            self.node_request(),
            &endpoint_id.to_string(),
            command,
            options,
        )
    }

    /// Call from the terminal's main thread, outside a Tokio runtime.
    pub fn shell(&self, endpoint_id: &str) -> Result<i32> {
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        aidesk_rc::embedded::shell(
            &self.identity().key_path,
            self.node_request(),
            &endpoint_id.to_string(),
        )
    }

    pub fn copy(&self, from: &str, to: &str, options: CopyOptions) -> Result<()> {
        aidesk_rc::embedded::copy(
            &self.identity().key_path,
            self.node_request(),
            from,
            to,
            options,
        )
    }

    pub fn windows(
        &self,
        endpoint_id: &str,
        filter: Option<&str>,
        wait: f64,
        json: bool,
    ) -> Result<()> {
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        aidesk_rc::embedded::windows(
            &self.identity().key_path,
            self.node_request(),
            &endpoint_id.to_string(),
            filter,
            wait,
            json,
        )
    }

    pub fn shot(&self, endpoint_id: &str, options: ShotOptions) -> Result<()> {
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        aidesk_rc::embedded::shot(
            &self.identity().key_path,
            self.node_request(),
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

    pub fn ui(&self, endpoint_id: &str, action: GuiRequest, json: bool) -> Result<()> {
        let endpoint_id = endpoint_id.parse::<aidesk_rc::embedded::EndpointId>()?;
        aidesk_rc::embedded::ui(
            &self.identity().key_path,
            self.node_request(),
            &endpoint_id.to_string(),
            action,
            json,
        )
    }

    #[cfg(feature = "desktop")]
    pub fn view(&self, command: EmbeddedView) -> Result<()> {
        anyhow::ensure!(
            command.key()? == self.identity().key_path,
            "viewer key does not match the local node identity"
        );
        command.run(self.node_request())
    }
}
