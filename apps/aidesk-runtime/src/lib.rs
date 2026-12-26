//! Local Runtime host and clients. Starting a client never starts a node.
mod command;
mod device_api;
mod heartbeat;
mod host;
mod ipc;
mod runtime_client;

pub use heartbeat::Status as HeartbeatStatus;
pub use host::Host;
pub use runtime_client::{
    AccountDirectory, Login, RemoteError, RestoredSession, RuntimeClient, RuntimeInfo,
};

#[cfg(feature = "desktop")]
pub mod lobby;
