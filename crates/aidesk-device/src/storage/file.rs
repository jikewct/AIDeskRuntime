//! Plaintext sessions for one private Runtime data directory.
use super::{Session, SessionStore, StorageError, scope_key};
use std::{
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

pub struct FileSessionStore {
    directory: PathBuf,
}

impl FileSessionStore {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            directory: data_dir.as_ref().join("sessions"),
        }
    }

    fn path(&self, scope: &str) -> PathBuf {
        self.directory.join(format!("{}.json", scope_key(scope)))
    }

    fn prepare(&self) -> Result<(), StorageError> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.directory)?;
        if !check_path(&self.directory, true)? {
            return Err(StorageError::Unavailable);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.directory, fs::Permissions::from_mode(0o700))?;
        }
        #[cfg(windows)]
        restrict_owner(&self.directory)?;
        Ok(())
    }
}

impl From<io::Error> for StorageError {
    fn from(_: io::Error) -> Self {
        Self::Unavailable
    }
}

// Do not follow links, including Windows junctions, or open a FIFO as a session.
fn check_path(path: &Path, directory: bool) -> Result<bool, StorageError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(StorageError::Unavailable);
        }
    }
    if (directory && !meta.is_dir()) || (!directory && !meta.is_file()) {
        return Err(StorageError::Unavailable);
    }
    Ok(true)
}

impl SessionStore for FileSessionStore {
    fn load(&self, scope: &str) -> Result<Option<Session>, StorageError> {
        let path = self.path(scope);
        if !check_path(&self.directory, true)? || !check_path(&path, false)? {
            return Ok(None);
        }
        let file = fs::File::open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if file.metadata()?.permissions().mode() & 0o077 != 0 {
                return Err(StorageError::Unavailable);
            }
        }
        serde_json::from_reader(io::BufReader::new(file))
            .map(Some)
            .map_err(|e| {
                if e.is_io() {
                    StorageError::Unavailable
                } else {
                    StorageError::InvalidData
                }
            })
    }

    fn save(&self, scope: &str, session: &Session) -> Result<(), StorageError> {
        self.prepare()?;
        let path = self.path(scope);
        check_path(&path, false)?;
        let mut temp = private_temp_file(&self.directory)?;
        serde_json::to_writer(&mut temp, session).map_err(|_| StorageError::Unavailable)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|_| StorageError::Unavailable)?;
        Ok(())
    }

    fn clear(&self, scope: &str) -> Result<(), StorageError> {
        let path = self.path(scope);
        if check_path(&self.directory, true)? && check_path(&path, false)? {
            match fs::remove_file(path) {
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                result => result?,
            }
        }
        Ok(())
    }
}

/// Prepare an owner-only file before writing any private Runtime data.
pub fn private_temp_file(directory: &Path) -> Result<tempfile::NamedTempFile, StorageError> {
    let temp = tempfile::NamedTempFile::new_in(directory)?;
    #[cfg(windows)]
    restrict_owner(temp.path())?;
    Ok(temp)
}

#[cfg(windows)]
fn restrict_owner(path: &Path) -> Result<(), StorageError> {
    use std::{os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            },
            DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, SetFileSecurityW,
        },
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut descriptor = ptr::null_mut();
    // Protected DACL with full access for the object's owner only. Both strings
    // are NUL terminated. Windows allocates the descriptor and LocalFree releases it.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            windows_sys::w!("D:P(A;;FA;;;OW)"),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        ) == 0
        {
            return Err(StorageError::Unavailable);
        }
        let ok = SetFileSecurityW(
            name.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            descriptor,
        );
        LocalFree(descriptor);
        if ok == 0 {
            return Err(StorageError::Unavailable);
        }
    }
    Ok(())
}
