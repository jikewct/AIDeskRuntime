use serde::{Deserialize, Serialize};
use std::fmt;

/// Public identity metadata for the local Runtime; contains no private key bytes.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalDeviceInfo {
    pub endpoint_id: String,
    pub key_path: std::path::PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct User {
    pub id: String,
    pub username: String,
    pub role: String,
    pub status: String,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Device {
    pub id: String,
    pub device_code: String,
    pub endpoint_id: String,
    pub name: String,
    pub platform: String,
    pub runtime_version: String,
    pub created_at: String,
    pub bound_at: Option<String>,
    #[serde(default)]
    pub last_seen_at: Option<String>,
    #[serde(default)]
    pub online: bool,
    #[serde(default)]
    pub is_current: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DeviceMetadata {
    pub name: String,
    pub platform: String,
    pub runtime_version: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct DevicePage {
    pub devices: Vec<Device>,
    pub next_cursor: Option<String>,
}

/// Serializable for a credential store. Debug output always redacts the token.
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub user: User,
    pub expires_at: u64,
    pub(crate) access_token: String,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("user", &self.user)
            .field("expires_at", &self.expires_at)
            .field("access_token", &"[REDACTED]")
            .finish()
    }
}

#[derive(Deserialize)]
pub(crate) struct LoginResponse {
    pub access_token: String,
    pub token_type: String,
    pub expires_in: u64,
    pub user: User,
}

#[derive(Deserialize)]
pub(crate) struct Challenge {
    pub challenge_id: String,
    pub message: String,
    pub expires_in: u32,
}
