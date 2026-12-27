//! Business clients attach to the owning Host; they never create an account service.
use crate::ipc;
use aidesk_device::{Device, LocalDeviceInfo, User};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static REQUEST_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub version: String,
    pub endpoint_id: String,
    pub device_code: Option<String>,
    pub user: Option<User>,
    pub heartbeat: crate::HeartbeatStatus,
    pub node_running: bool,
}

#[derive(Serialize, Deserialize)]
pub struct RuntimeInfo {
    pub api_version: u32,
    pub runtime_version: String,
    pub endpoint_id: String,
    pub server_origin: String,
    pub methods: Vec<String>,
    pub heartbeat: crate::HeartbeatStatus,
}

#[derive(Deserialize)]
pub struct AccountDirectory {
    pub user: User,
    pub devices: Vec<Device>,
}

#[derive(Serialize, Deserialize)]
pub struct Login {
    pub user: User,
    pub device_bound: bool,
    pub binding_error: Option<RemoteError>,
}

#[derive(Deserialize)]
pub struct RestoredSession {
    pub authenticated: bool,
    pub user: Option<User>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RemoteError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RemoteError {}

#[derive(Clone)]
pub struct RuntimeClient {
    pub(crate) connections: crate::ai_subscription::Connections,
    ipc: ipc::Client,
    identity: LocalDeviceInfo,
    origin: String,
}

impl RuntimeClient {
    pub async fn connect(data_dir: Option<&Path>) -> Result<Self> {
        let dir = aidesk_device::resolve_data_dir(data_dir)?;
        tokio::task::spawn_blocking(move || Self::from_key(dir.join("device.key"))).await?
    }

    /// Used by desktop-side internal commands as well as normal CLI discovery.
    pub fn from_key(key: PathBuf) -> Result<Self> {
        let key = std::path::absolute(key)?;
        let ipc = ipc::Client::discover(&key)?;
        let info: RuntimeInfo = serde_json::from_value(call(&ipc, "runtime.info", json!({}))?)?;
        ensure!(
            info.endpoint_id == ipc.endpoint_id(),
            "Runtime identity mismatch"
        );
        let identity: LocalDeviceInfo =
            serde_json::from_value(call(&ipc, "device.identity", json!({}))?)?;
        ensure!(
            identity.endpoint_id == ipc.endpoint_id(),
            "Runtime identity mismatch"
        );
        // Canonicalization follows the directory, without reading key contents.
        ensure!(
            std::fs::canonicalize(&identity.key_path)? == std::fs::canonicalize(&key)?,
            "Runtime data directory mismatch"
        );
        let origin = info.server_origin;
        Ok(Self {
            ipc,
            connections: Default::default(),
            identity,
            origin,
        })
    }

    pub fn identity(&self) -> &LocalDeviceInfo {
        &self.identity
    }

    pub fn server_origin(&self) -> &str {
        &self.origin
    }

    pub(crate) fn node_request(&self) -> aidesk_rc::embedded::NodeRequest {
        let ipc = self.ipc.clone();
        std::sync::Arc::new(move |request| ipc.request(request))
    }

    /// Ask the Host owner to shut down. The acknowledgement precedes cleanup.
    pub async fn request_stop(&self) -> Result<()> {
        self.request("runtime.stop", json!({})).await
    }

    /// Last known Host state. Does not revalidate the account or contact the network.
    pub async fn status(&self) -> Result<RuntimeStatus> {
        self.request("runtime.status", json!({})).await
    }

    pub async fn info(&self) -> Result<RuntimeInfo> {
        self.request("runtime.info", json!({})).await
    }

    pub async fn register(&self, username: &str, password: &str) -> Result<User> {
        self.request(
            "auth.register",
            json!({ "username": username, "password": password }),
        )
        .await
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<Login> {
        self.request(
            "auth.login",
            json!({ "username": username, "password": password }),
        )
        .await
    }

    pub async fn restore(&self) -> Result<RestoredSession> {
        self.request("auth.restore", json!({})).await
    }

    pub async fn me(&self) -> Result<User> {
        self.request("auth.me", json!({})).await
    }

    pub async fn logout(&self) -> Result<()> {
        self.request("auth.logout", json!({})).await
    }

    pub async fn get_device_code(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct Code {
            device_code: String,
        }
        Ok(self
            .request::<Code>("device.code", json!({}))
            .await?
            .device_code)
    }

    pub async fn bind_device(&self) -> Result<Device> {
        self.request("device.bind", json!({})).await
    }

    pub async fn list_devices(&self) -> Result<Vec<Device>> {
        self.request("device.list", json!({})).await
    }

    pub async fn directory(&self) -> Result<AccountDirectory> {
        self.request("device.directory", json!({})).await
    }

    pub async fn device(&self, code: &str) -> Result<Device> {
        self.request("device.get", json!({"device_code": code}))
            .await
    }

    pub async fn rename_device(&self, code: &str, name: &str) -> Result<Device> {
        self.request("device.rename", json!({"device_code": code, "name": name}))
            .await
    }

    pub async fn unbind_device(&self, code: &str) -> Result<()> {
        self.request("device.unbind", json!({"device_code": code}))
            .await
    }

    pub async fn heartbeat(&self) -> Result<Device> {
        self.request("device.heartbeat", json!({})).await
    }

    pub async fn heartbeat_status(&self) -> Result<crate::HeartbeatStatus> {
        self.request("device.heartbeat.status", json!({})).await
    }

    pub(crate) async fn request<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T> {
        let ipc = self.ipc.clone();
        let method = method.to_owned();
        // Transport failures are never automatically retried: a write may have committed.
        let value = tokio::task::spawn_blocking(move || call(&ipc, &method, params)).await??;
        Ok(serde_json::from_value(value)?)
    }
}

fn call(ipc: &ipc::Client, method: &str, params: Value) -> Result<Value> {
    let id = format!(
        "cli-{}-{}",
        std::process::id(),
        REQUEST_ID.fetch_add(1, Ordering::Relaxed)
    );
    let response =
        ipc.request(&json!({"version":1,"id":id,"method":method,"params":params}).to_string())?;
    let response: Value =
        serde_json::from_str(&response).context("invalid Runtime API response")?;
    ensure!(
        response["version"] == 1 && response["id"] == id,
        "Runtime API version or request ID mismatch"
    );
    match (response.get("result"), response.get("error")) {
        (Some(result), None) => Ok(result.clone()),
        (None, Some(error)) => Err(serde_json::from_value::<RemoteError>(error.clone())?.into()),
        _ => anyhow::bail!("invalid Runtime API response envelope"),
    }
}
