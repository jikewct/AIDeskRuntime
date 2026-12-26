use crate::command::CommandClient;
use aidesk_rc::CopyOptions;
use anyhow::{Result, bail};
use clap::Args;

#[derive(Args)]
pub(crate) struct CopyArgs {
    /// Exclude file names or globs (repeatable).
    #[arg(long)]
    exclude: Vec<String>,
    /// Maximum bytes in MiB; 0 means unlimited.
    #[arg(long, default_value_t = 0)]
    max_size: u64,
    #[arg(long)]
    admin: bool,
    from: String,
    to: String,
}

impl CopyArgs {
    fn remote(&self) -> Result<(&str, &str, bool)> {
        fn remote_side(path: &str) -> Option<(&str, &str)> {
            path.split_once(':')
                .filter(|(device, _)| device.chars().count() > 1)
        }
        match (remote_side(&self.from), remote_side(&self.to)) {
            (None, Some((device, path))) => Ok((device, path, true)),
            (Some((device, path)), None) => Ok((device, path, false)),
            (Some(_), Some(_)) => {
                bail!("both sides are remote paths; copy requires one local path")
            }
            (None, None) => bail!("one side must be device_code:path"),
        }
    }

    pub(crate) fn device_code(&self) -> Result<&str> {
        Ok(self.remote()?.0)
    }

    pub(crate) fn run(self, client: CommandClient, endpoint_id: &str) -> Result<i32> {
        let (_, path, upload) = self.remote()?;
        let remote = format!("{endpoint_id}:{path}");
        let options = CopyOptions {
            excludes: self.exclude,
            max_bytes: self.max_size.saturating_mul(1024 * 1024),
            admin: self.admin,
        };
        if upload {
            client.copy(&self.from, &remote, options)?;
        } else {
            client.copy(&remote, &self.to, options)?;
        }
        Ok(0)
    }
}
