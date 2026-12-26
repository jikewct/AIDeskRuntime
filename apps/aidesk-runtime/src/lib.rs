//! Local Runtime host and clients. Starting a client never starts a node.
mod command;
mod device_api;
mod heartbeat;
mod host;
mod ipc;
mod remote_service;
mod runtime_client;

pub use aidesk_rc::{ShellKind, embedded::ExecResult};
pub use remote_service::{ExecOptions, RemoteService, RemoteTarget};

pub use heartbeat::Status as HeartbeatStatus;
pub use host::Host;
pub use runtime_client::{
    AccountDirectory, Login, RemoteError, RestoredSession, RuntimeClient, RuntimeInfo,
    RuntimeStatus,
};

#[cfg(feature = "desktop")]
pub mod lobby;
