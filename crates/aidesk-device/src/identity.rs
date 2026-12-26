use std::{
    fmt, fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

use iroh_base::SecretKey;
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("Cannot access local device identity storage")]
    Io(#[from] std::io::Error),
    #[error("Device key must contain exactly 32 bytes")]
    InvalidKey,
    #[error("Device challenge does not match the account and device")]
    InvalidChallenge,
    #[error("Device key must be a regular file, not a directory or symbolic link")]
    InvalidKeyFile,
    #[error(
        "Cannot determine the current user's home directory; set --data-dir or AIDESK_DATA_DIR"
    )]
    DataDirectoryUnavailable,
    #[error("Device identity initialization worker failed")]
    InitializationFailed,
}

pub fn default_data_dir() -> Result<PathBuf, IdentityError> {
    dirs::home_dir()
        .map(|p| p.join(".aidesk"))
        .ok_or(IdentityError::DataDirectoryUnavailable)
}

pub struct DeviceIdentity(SecretKey);

impl fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("endpoint_id", &self.endpoint_id())
            .finish()
    }
}

impl DeviceIdentity {
    /// Reads an existing rc Node key. Missing or malformed keys are never replaced.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, IdentityError> {
        let path = path.as_ref();
        if !fs::symlink_metadata(path)?.file_type().is_file() {
            return Err(IdentityError::InvalidKeyFile);
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(33));
        fs::File::open(path)?.take(33).read_to_end(&mut bytes)?;
        let key = Zeroizing::new(
            <[u8; 32]>::try_from(bytes.as_slice()).map_err(|_| IdentityError::InvalidKey)?,
        );
        Ok(Self(SecretKey::from_bytes(&key)))
    }

    /// Publishes a complete key atomically. Existing keys are never replaced;
    /// concurrent initializers all load the same winning key.
    pub fn load_or_create(path: impl AsRef<Path>) -> Result<Self, IdentityError> {
        let path = path.as_ref();
        match fs::symlink_metadata(path) {
            Ok(_) => return Self::load(path),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut directory = fs::DirBuilder::new();
        directory.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            directory.mode(0o700);
        }
        directory.create(parent)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".device-key-")
            .tempfile_in(parent)?;
        let secret = SecretKey::generate();
        let bytes = Zeroizing::new(secret.to_bytes());
        temporary.write_all(bytes.as_slice())?;
        temporary.as_file().sync_all()?;
        match temporary.persist_noclobber(path) {
            Ok(_) => {}
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.error.into()),
        }
        Self::load(path)
    }

    pub fn endpoint_id(&self) -> String {
        hex(self.0.public().as_bytes())
    }

    /// Device-only proofs have their own domain, independent of account proofs.
    pub fn sign_device_challenge(
        &self,
        device_code: Option<&str>,
        challenge_id: &str,
        message: &str,
    ) -> Result<String, IdentityError> {
        if challenge_id.len() != 64
            || !challenge_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(IdentityError::InvalidChallenge);
        }
        let expected = match device_code {
            Some(code) if code.len() == 10 && code.bytes().all(|b| b.is_ascii_digit()) => {
                format!(
                    "aidesk/device-heartbeat/v2\n{challenge_id}\n{code}\n{}",
                    self.endpoint_id()
                )
            }
            Some(_) => return Err(IdentityError::InvalidChallenge),
            None => format!(
                "aidesk/device-registration/v2\n{challenge_id}\n{}",
                self.endpoint_id()
            ),
        };
        if message != expected {
            return Err(IdentityError::InvalidChallenge);
        }
        Ok(hex(&self.0.sign(message.as_bytes()).to_bytes()))
    }

    pub fn sign_heartbeat_challenge(
        &self,
        user_id: &str,
        device_code: &str,
        challenge_id: &str,
        message: &str,
    ) -> Result<String, IdentityError> {
        if user_id
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0)
            .map(|id| id.to_string())
            .as_deref()
            != Some(user_id)
            || device_code.len() != 10
            || !device_code.bytes().all(|b| b.is_ascii_digit())
            || challenge_id.len() != 64
            || !challenge_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(IdentityError::InvalidChallenge);
        }
        let expected = format!(
            "aidesk/device-heartbeat/v1\n{challenge_id}\n{user_id}\n{device_code}\n{}",
            self.endpoint_id()
        );
        if message != expected {
            return Err(IdentityError::InvalidChallenge);
        }
        Ok(hex(&self.0.sign(message.as_bytes()).to_bytes()))
    }

    /// This is deliberately not a general-purpose signing interface.
    pub fn sign_registration_challenge(
        &self,
        user_id: &str,
        challenge_id: &str,
        message: &str,
    ) -> Result<String, IdentityError> {
        if user_id
            .parse::<u64>()
            .ok()
            .filter(|id| *id > 0)
            .map(|id| id.to_string())
            .as_deref()
            != Some(user_id)
            || challenge_id.len() != 64
            || !challenge_id
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(IdentityError::InvalidChallenge);
        }
        let expected = format!(
            "aidesk/device-registration/v1\n{challenge_id}\n{user_id}\n{}",
            self.endpoint_id()
        );
        if message != expected {
            return Err(IdentityError::InvalidChallenge);
        }
        Ok(hex(&self.0.sign(message.as_bytes()).to_bytes()))
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
