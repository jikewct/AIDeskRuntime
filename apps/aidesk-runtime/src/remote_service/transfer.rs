use super::RemoteService;
use crate::CopyOptions;
use anyhow::{Result, ensure};
use std::{path::Path, time::Instant};

#[derive(Debug)]
pub struct CopyResult {
    pub files: u64,
    pub bytes: u64,
    pub duration_ms: u64,
}

fn windows_absolute(path: &str) -> bool {
    let b = path.as_bytes();
    (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'/' | b'\\'))
        || path.strip_prefix(r"\\").is_some_and(|rest| {
            let mut parts = rest.split(['\\', '/']);
            (0..2).all(|_| parts.next().is_some_and(|s| !s.is_empty()))
        })
}

impl RemoteService<'_> {
    pub async fn upload(
        &self,
        device_code: &str,
        local_path: impl AsRef<Path>,
        remote_path: &str,
        options: CopyOptions,
    ) -> Result<CopyResult> {
        self.transfer(device_code, local_path.as_ref(), remote_path, options, true)
            .await
    }
    pub async fn download(
        &self,
        device_code: &str,
        remote_path: &str,
        local_path: impl AsRef<Path>,
        options: CopyOptions,
    ) -> Result<CopyResult> {
        self.transfer(
            device_code,
            local_path.as_ref(),
            remote_path,
            options,
            false,
        )
        .await
    }
    async fn transfer(
        &self,
        code: &str,
        local: &Path,
        remote: &str,
        options: CopyOptions,
        upload: bool,
    ) -> Result<CopyResult> {
        ensure!(local.is_absolute(), "local path must be absolute");
        ensure!(
            (remote.starts_with('/') || windows_absolute(remote)) && !remote.contains('\0'),
            "remote path must be absolute"
        );
        let local = local.to_owned();
        let remote = remote.to_owned();
        self.run(code, move |key, request, id, platform| {
            // rc expands relative paths under the peer's home. Never let a path
            // for another OS silently turn into a relative one.
            let absolute = if platform.eq_ignore_ascii_case("windows") {
                windows_absolute(&remote)
            } else {
                remote.starts_with('/')
            };
            ensure!(absolute, "expected an absolute path on {platform}");
            let start = Instant::now();
            let (files, bytes) =
                aidesk_rc::embedded::transfer(&key, request, id, upload, local, &remote, options)?;
            Ok(CopyResult {
                files,
                bytes,
                duration_ms: start.elapsed().as_millis() as u64,
            })
        })
        .await
    }
}
