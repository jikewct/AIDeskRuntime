//! Account HTTP client and device directory service.
mod client;
mod identity;
mod service;
mod storage;
mod types;

pub use client::{AuthClient, ClientConfig, Error};
pub use identity::{DeviceIdentity, IdentityError, default_data_dir, resolve_data_dir};
pub use service::{DeviceService, LoginResult};
#[cfg(all(
    feature = "native-keyring",
    any(target_os = "macos", windows, target_os = "linux")
))]
pub use storage::KeyringSessionStore;
pub use storage::{
    FileSessionStore, MemorySessionStore, SessionStore, StorageError, private_temp_file,
};
pub use types::{Device, LocalDeviceInfo, Session, User};
