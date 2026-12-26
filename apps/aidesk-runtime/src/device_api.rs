//! Versioned account/device requests on the Runtime's authenticated IPC.
use aidesk_device::{DeviceService, Error, LocalDeviceInfo};
#[cfg(test)]
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::sync::Mutex;

pub(crate) const VERSION: u32 = 1;
const METHODS: &[&str] = &[
    "runtime.info",
    "device.identity",
    "auth.register",
    "auth.login",
    "auth.logout",
    "auth.restore",
    "auth.me",
    "device.code",
    "device.bind",
    "device.list",
    "device.directory",
    "device.get",
    "device.rename",
    "device.unbind",
    "device.heartbeat",
    "device.heartbeat.status",
];

pub(crate) struct DeviceApi {
    service: Mutex<DeviceService>,
    requests: Mutex<()>,
    identity: LocalDeviceInfo,
    origin: String,
    heartbeat: std::sync::RwLock<crate::heartbeat::Status>,
    peer_sync: std::sync::RwLock<Option<aidesk_rc::AccountPeerSync>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    version: u32,
    #[serde(rename = "id")]
    _id: String,
    method: String,
    #[serde(default = "empty_params")]
    params: Value,
}

fn empty_params() -> Value {
    json!({})
}

#[derive(Debug, Serialize)]
pub(crate) struct ApiError {
    pub(crate) code: &'static str,
    message: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<u16>,
}

impl ApiError {
    fn new(code: &'static str, message: &'static str) -> Self {
        Self {
            code,
            message,
            status: None,
        }
    }
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        // Do not echo server bodies, error codes, credentials or submitted input.
        match error {
            Error::InvalidInput(message) => Self::new("invalid_params", message),
            Error::NotAuthenticated => Self::new("not_authenticated", "Login is required"),
            Error::AlreadyAuthenticated => {
                Self::new("already_authenticated", "Log out before switching accounts")
            }
            Error::Storage(_) => Self::new(
                "credential_store_error",
                "Cannot access the credential store",
            ),
            Error::Identity(_) => Self::new(
                "identity_error",
                "Cannot use the local device identity or challenge",
            ),
            Error::Transport(_) => Self::new("network_error", "Account server request failed"),
            Error::Protocol(_) => Self::new("protocol_error", "Unexpected account server response"),
            Error::Configuration(_) => Self::new(
                "configuration_error",
                "Invalid account client configuration",
            ),
            Error::Api { status, .. } => {
                let (code, message) = match status {
                    400 => (
                        "invalid_params",
                        "Account server rejected the request parameters",
                    ),
                    401 => (
                        "not_authenticated",
                        "Session is invalid or credentials were rejected",
                    ),
                    403 => ("forbidden", "Operation is not permitted"),
                    404 => ("not_found", "Requested resource was not found"),
                    409 => ("conflict", "Operation conflicts with existing state"),
                    429 => ("rate_limited", "Account server rate limit exceeded"),
                    _ => ("server_error", "Account server rejected the request"),
                };
                Self {
                    code,
                    message,
                    status: Some(status),
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

// Deliberately no Debug implementation for credentials or requests.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    username: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Code {
    device_code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rename {
    device_code: String,
    name: String,
}

enum Operation {
    Info,
    Identity,
    Register(Credentials),
    Login(Credentials),
    Logout,
    Restore,
    Me,
    BindDevice,
    DeviceCode,
    List,
    Directory,
    Get(Code),
    Rename(Rename),
    Unbind(Code),
    Heartbeat,
    HeartbeatStatus,
}

fn params<T: DeserializeOwned>(value: Value) -> std::result::Result<T, ApiError> {
    serde_json::from_value(value)
        .map_err(|_| ApiError::new("invalid_params", "Invalid or unexpected method parameters"))
}

fn validate_code(code: &str) -> std::result::Result<(), ApiError> {
    if code.len() != 10 || !code.bytes().all(|c| c.is_ascii_digit()) {
        return Err(ApiError::new(
            "invalid_params",
            "device_code must be a string of exactly 10 digits",
        ));
    }
    Ok(())
}

impl Operation {
    fn parse(method: &str, value: Value) -> std::result::Result<Self, ApiError> {
        let op = match method {
            "runtime.info" => {
                let _: Empty = params(value)?;
                Self::Info
            }
            "device.identity" => {
                let _: Empty = params(value)?;
                Self::Identity
            }
            "auth.register" => Self::Register(params(value)?),
            "auth.login" => Self::Login(params(value)?),
            "auth.logout" => {
                let _: Empty = params(value)?;
                Self::Logout
            }
            "auth.restore" => {
                let _: Empty = params(value)?;
                Self::Restore
            }
            "auth.me" => {
                let _: Empty = params(value)?;
                Self::Me
            }
            "device.bind" => {
                let _: Empty = params(value)?;
                Self::BindDevice
            }
            "device.code" => {
                let _: Empty = params(value)?;
                Self::DeviceCode
            }
            "device.list" => {
                let _: Empty = params(value)?;
                Self::List
            }
            "device.directory" => {
                let _: Empty = params(value)?;
                Self::Directory
            }
            "device.get" => Self::Get(params(value)?),
            "device.rename" => Self::Rename(params(value)?),
            "device.unbind" => Self::Unbind(params(value)?),
            "device.heartbeat" => {
                let _: Empty = params(value)?;
                Self::Heartbeat
            }
            "device.heartbeat.status" => {
                let _: Empty = params(value)?;
                Self::HeartbeatStatus
            }
            _ => {
                return Err(ApiError::new(
                    "method_not_found",
                    "Unknown Runtime API method",
                ));
            }
        };
        match &op {
            Self::Get(p) | Self::Unbind(p) => validate_code(&p.device_code)?,
            Self::Rename(p) => validate_code(&p.device_code)?,
            _ => {}
        }
        Ok(op)
    }
}

impl DeviceApi {
    pub(crate) fn new(service: DeviceService) -> Self {
        let identity = service.local_device_info();
        let origin = service.server_origin().to_owned();
        Self {
            service: Mutex::new(service),
            requests: Mutex::new(()),
            identity,
            origin,
            heartbeat: std::sync::RwLock::new(crate::heartbeat::Status::default()),
            peer_sync: std::sync::RwLock::new(None),
        }
    }

    pub(crate) fn identity(&self) -> &LocalDeviceInfo {
        &self.identity
    }

    pub(crate) async fn request(&self, text: &str) -> String {
        let value: Value = match serde_json::from_str(text) {
            Ok(value) => value,
            Err(_) => {
                return Self::reply(
                    None,
                    Err(ApiError::new("invalid_request", "Invalid JSON request")),
                );
            }
        };
        let id = value
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty() && id.len() <= 128)
            .map(str::to_owned);
        let result = async {
            if id.is_none() {
                return Err(ApiError::new(
                    "invalid_request",
                    "id must contain 1-128 bytes",
                ));
            }
            let request: Request = serde_json::from_value(value)
                .map_err(|_| ApiError::new("invalid_request", "Invalid request envelope"))?;
            if request.version != VERSION {
                return Err(ApiError::new(
                    "unsupported_version",
                    "Unsupported Runtime API version",
                ));
            }
            let operation = Operation::parse(&request.method, request.params)?;
            self.execute(operation).await
        }
        .await;
        Self::reply(id, result)
    }

    fn reply(id: Option<String>, result: std::result::Result<Value, ApiError>) -> String {
        let response = match result {
            Ok(result) => json!({"version": VERSION, "id": id, "result": result}),
            Err(error) => json!({"version": VERSION, "id": id, "error": error}),
        };
        let reply = response.to_string();
        if reply.len() > crate::ipc::LIMIT {
            json!({"version":VERSION,"id":response["id"],"error":ApiError::new("response_too_large", "Runtime API response exceeds the IPC size limit")}).to_string()
        } else {
            reply
        }
    }

    async fn execute(&self, operation: Operation) -> std::result::Result<Value, ApiError> {
        match operation {
            Operation::Info => {
                return Ok(json!({
                    "api_version": VERSION, "runtime_version": env!("CARGO_PKG_VERSION"),
                    "server_origin": self.origin, "endpoint_id": self.identity.endpoint_id,
                    "methods": METHODS, "heartbeat": self.heartbeat_status(),
                }));
            }
            Operation::Identity => return Ok(json!(self.identity)),
            Operation::HeartbeatStatus => return Ok(json!(self.heartbeat_status())),
            _ => {}
        }
        // Reject concurrent foreground requests before side effects. A foreground
        // request may wait for an accepted heartbeat, then takes precedence over
        // the next background tick. rc and diagnostic reads never wait here.
        let _request = self.requests.try_lock().map_err(|_| {
            ApiError::new("busy", "Another account or device request is in progress")
        })?;
        let mut service = self.service.lock().await;
        match operation {
            Operation::DeviceCode => {
                let code = service.get_device_code().await?;
                self.heartbeat.write().unwrap().device_code = Some(code.clone());
                Ok(json!({"device_code": code}))
            }
            Operation::Heartbeat => Ok(json!(self.report_presence(&mut service).await?)),
            Operation::Register(p) => Ok(json!(service.register(&p.username, &p.password).await?)),
            _ => {
                let result = self.account_request(&mut service, operation).await;
                if service.current_user().is_none()
                    || result
                        .as_ref()
                        .is_err_and(|e| e.code == "credential_store_error")
                {
                    self.sync_account_peers(&[])?;
                }
                result
            }
        }
    }

    /// Account operations share credentials but never drive device presence.
    async fn account_request(
        &self,
        service: &mut DeviceService,
        operation: Operation,
    ) -> std::result::Result<Value, ApiError> {
        let previous = service.current_user().map(|u| u.id.clone());
        if let Operation::Login(p) = operation {
            let result = service.login(&p.username, &p.password).await;
            if previous.as_deref() != service.current_user().map(|u| u.id.as_str()) {
                self.sync_account_peers(&[])?;
            }
            let login = result?;
            self.heartbeat.write().unwrap().device_code =
                service.local_device().map(|d| d.device_code.clone());
            return Ok(json!({
                "user": login.user,
                "device_bound": login.binding.is_ok(),
                "binding_error": login.binding.err().map(ApiError::from),
            }));
        }
        if matches!(operation, Operation::Logout) {
            service.logout().await?;
            return Ok(Value::Null);
        }
        let user = if matches!(operation, Operation::Restore | Operation::Me) {
            service.restore_session().await?
        } else {
            service.sync_session().await?
        };
        if previous.as_deref() != user.map(|u| u.id.as_str()) {
            self.sync_account_peers(&[])?;
        }
        match operation {
            Operation::Restore => Ok(json!({"authenticated": user.is_some(), "user": user})),
            _ if user.is_none() => Err(Error::NotAuthenticated.into()),
            Operation::Me => Ok(json!(user)),
            Operation::BindDevice => Ok(json!(service.bind_device().await?)),
            Operation::List | Operation::Directory => {
                let devices = service.list_devices().await?;
                self.sync_directory_peers(&devices)?;
                if matches!(operation, Operation::Directory) {
                    Ok(json!({"user": service.current_user(), "devices": devices}))
                } else {
                    Ok(json!(devices))
                }
            }
            Operation::Get(p) => Ok(json!(service.device(&p.device_code).await?)),
            Operation::Rename(p) => {
                Ok(json!(service.rename_device(&p.device_code, &p.name).await?))
            }
            Operation::Unbind(p) => {
                service.unbind_device(&p.device_code).await?;
                self.sync_account_peers(&[])?;
                Ok(Value::Null)
            }
            _ => unreachable!(),
        }
    }

    pub(crate) fn heartbeat_status(&self) -> crate::heartbeat::Status {
        self.heartbeat.read().unwrap().clone()
    }

    pub(crate) fn set_heartbeat_status(&self, status: crate::heartbeat::Status) {
        *self.heartbeat.write().unwrap() = status;
    }

    /// Run one automatic heartbeat without accessing account storage.
    pub(crate) async fn heartbeat_tick(
        &self,
    ) -> std::result::Result<aidesk_device::Device, ApiError> {
        let mut service = self.service.try_lock().map_err(|_| {
            ApiError::new("busy", "Another account or device request is in progress")
        })?;
        self.report_presence(&mut service).await
    }

    async fn report_presence(
        &self,
        service: &mut DeviceService,
    ) -> std::result::Result<aidesk_device::Device, ApiError> {
        let result = service.heartbeat().await;
        self.heartbeat.write().unwrap().device_code =
            service.local_device().map(|d| d.device_code.clone());
        result.map_err(Into::into)
    }

    /// Revalidate remote-control membership even when the lobby is closed.
    pub(crate) async fn refresh_account_peers(&self) {
        let mut service = self.service.lock().await;
        let devices = match service.sync_session().await {
            Ok(Some(_)) => service.list_devices().await.ok(),
            _ => None,
        };
        let _ = self.sync_directory_peers(devices.as_deref().unwrap_or_default());
    }

    pub(crate) fn set_peer_sync(&self, sync: Option<aidesk_rc::AccountPeerSync>) {
        let mut current = self.peer_sync.write().unwrap();
        if let Some(previous) = current.take() {
            let _ = previous(&[]);
        }
        *current = sync;
    }

    fn sync_directory_peers(
        &self,
        devices: &[aidesk_device::Device],
    ) -> std::result::Result<(), ApiError> {
        // An unbound local identity must not act as an account member.
        let peers = if devices
            .iter()
            .any(|device| device.endpoint_id == self.identity.endpoint_id)
        {
            devices
                .iter()
                .filter(|device| device.endpoint_id != self.identity.endpoint_id)
                .map(|device| device.endpoint_id.clone())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        self.sync_account_peers(&peers)
    }

    fn sync_account_peers(&self, peers: &[String]) -> std::result::Result<(), ApiError> {
        if let Some(sync) = self.peer_sync.read().unwrap().as_ref() {
            sync(peers).map_err(|_| {
                ApiError::new("identity_error", "Cannot update account peer discovery")
            })?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn for_test(identity: &LocalDeviceInfo) -> Result<std::sync::Arc<Self>> {
        use aidesk_device::{AuthClient, ClientConfig, MemorySessionStore};
        use std::sync::Arc;
        let client = AuthClient::new(ClientConfig::new("http://127.0.0.1:9"))?;
        let service = DeviceService::with_data_dir(
            client,
            Arc::new(MemorySessionStore::default()),
            identity
                .key_path
                .parent()
                .context("missing data directory")?,
        )
        .await?;
        anyhow::ensure!(service.local_device_info() == *identity);
        Ok(Arc::new(Self::new(service)))
    }
}

#[cfg(test)]
#[path = "device_api_tests.rs"]
mod tests;
