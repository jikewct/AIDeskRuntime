//! Local Runtime host and clients. Starting a client never starts a node.
mod ai_client;
mod ai_subscription;
mod ai_transport;
pub use ai_subscription::{AiStreamEvent, AiSubscription};
mod ai_service;
mod command;
pub use ai_client::*;
mod device_api;
mod heartbeat;
mod host;
mod ipc;
mod project_api;
mod project_client;
mod project_service;
pub use project_client::ProjectClient;
pub use project_service::{AiSession, Project};
mod remote_service;
mod runtime_client;

#[cfg(feature = "desktop")]
pub use aidesk_rc::desktop_bridge::SessionPhase;
pub use aidesk_rc::{
    CopyOptions,
    embedded::{MonitorInfo, UiNodeInfo, WindowInfo},
};
pub use aidesk_rc::{ShellKind, embedded::ExecResult};
pub use remote_service::*;

pub use heartbeat::Status as HeartbeatStatus;
pub use host::Host;
pub use runtime_client::{
    AccountDirectory, Login, RemoteError, RestoredSession, RuntimeClient, RuntimeInfo,
    RuntimeStatus,
};

#[cfg(feature = "desktop")]
pub mod lobby;
mod runtime_api;
