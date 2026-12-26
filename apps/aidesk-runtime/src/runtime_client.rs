//! Business clients attach to the owning Host; they never create an account service.
use crate::ipc;
use aidesk_device::LocalDeviceInfo;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static REQUEST_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub(crate) struct RemoteError {
    pub code: String,
    message: String,
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for RemoteError {}

#[derive(Clone)]
pub(crate) struct RuntimeClient {
    ipc: ipc::Client,
    identity: LocalDeviceInfo,
    origin: String,
}

impl RuntimeClient {
    pub(crate) async fn connect(data_dir: Option<&Path>) -> Result<Self> {
        let dir = match data_dir {
            Some(dir) => dir.to_owned(),
            None => aidesk_device::default_data_dir()?,
        };
        tokio::task::spawn_blocking(move || Self::from_key(dir.join("device.key"))).await?
    }

    /// Used by desktop-side internal commands as well as normal CLI discovery.
    pub(crate) fn from_key(key: PathBuf) -> Result<Self> {
        let key = std::path::absolute(key)?;
        let ipc = ipc::Client::discover(&key)?;
        let info = call(&ipc, "runtime.info", json!({}))?;
        ensure!(
            info["endpoint_id"].as_str() == Some(ipc.endpoint_id()),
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
        let origin = info["server_origin"]
            .as_str()
            .context("missing Runtime account server")?
            .to_owned();
        Ok(Self {
            ipc,
            identity,
            origin,
        })
    }

    pub(crate) fn identity(&self) -> &LocalDeviceInfo {
        &self.identity
    }

    pub(crate) fn server_origin(&self) -> &str {
        &self.origin
    }

    pub(crate) fn transport(&self) -> ipc::Client {
        self.ipc.clone()
    }

    pub(crate) async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let ipc = self.ipc.clone();
        let method = method.to_owned();
        // Transport failures are never automatically retried: a write may have committed.
        tokio::task::spawn_blocking(move || call(&ipc, &method, params)).await?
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
        (None, Some(error)) => Err(RemoteError {
            code: error["code"]
                .as_str()
                .context("invalid Runtime error code")?
                .to_owned(),
            message: error["message"]
                .as_str()
                .context("invalid Runtime error message")?
                .to_owned(),
        }
        .into()),
        _ => anyhow::bail!("invalid Runtime API response envelope"),
    }
}
