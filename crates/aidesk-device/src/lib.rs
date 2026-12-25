//! Account HTTP client and device directory service.
mod client;
mod identity;
mod service;
mod storage;
mod types;

pub use client::{AuthClient, ClientConfig, Error};
pub use identity::{DeviceIdentity, IdentityError, default_data_dir};
pub use service::DeviceService;
#[cfg(all(
    feature = "native-keyring",
    any(target_os = "macos", windows, target_os = "linux")
))]
pub use storage::KeyringSessionStore;
pub use storage::{MemorySessionStore, SessionStore, StorageError};
pub use types::{Device, DeviceMetadata, DevicePage, LocalDeviceInfo, Session, User};
