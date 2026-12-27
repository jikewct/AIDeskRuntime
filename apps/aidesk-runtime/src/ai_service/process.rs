use super::*;
use std::{path::Path, process::Stdio};
use tokio::process::{Child, Command};

pub(super) fn command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    #[cfg(unix)]
    cmd.process_group(0);
    cmd
}

// A provider may leave subprocesses behind even after its main process exits.
#[cfg(unix)]
pub(super) struct Group(i32);
#[cfg(unix)]
impl Group {
    pub fn attach(child: &Child) -> Result<Self> {
        Ok(Self(child.id().ok_or_else(failed)? as i32))
    }
}
#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: process_group(0) created a dedicated group with this child's PID.
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}
#[cfg(windows)]
pub(super) struct Group {
    _job: std::os::windows::io::OwnedHandle,
}
#[cfg(windows)]
impl Group {
    pub fn attach(child: &Child) -> Result<Self> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::*;
        let process = child.raw_handle().ok_or_else(failed)?;
        // SAFETY: the new job handle is transferred to OwnedHandle exactly once.
        // The child owns its process handle throughout these calls.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(failed());
            }
            let guard = OwnedHandle::from_raw_handle(job);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(job, process) == 0
            {
                return Err(failed());
            }
            Ok(Self { _job: guard })
        }
    }
}
