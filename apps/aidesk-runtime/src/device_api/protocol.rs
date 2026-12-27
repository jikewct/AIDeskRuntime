//! Versioned account/device requests on the Runtime's authenticated IPC.
use super::DeviceApi;
use aidesk_device::Error;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub(crate) const VERSION: u32 = 1;
pub(super) const METHODS: &[&str] = &[
    "runtime.info",
    "runtime.status",
    "runtime.stop",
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
    pub(super) fn new(code: &'static str, message: &'static str) -> Self {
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
            Error::Storage(aidesk_device::StorageError::InvalidData) => Self::new(
                "credential_store_error",
                "Invalid stored session. Log out to remove the local session before signing in again",
            ),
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
pub(super) struct Credentials {
    pub(super) username: String,
    pub(super) password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Code {
    pub(super) device_code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Rename {
    pub(super) device_code: String,
    pub(super) name: String,
}

pub(super) enum Operation {
    Info,
    Status,
    Stop,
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
            "runtime.status" => {
                let _: Empty = params(value)?;
                Self::Status
            }
            "runtime.info" => {
                let _: Empty = params(value)?;
                Self::Info
            }
            "runtime.stop" => {
                let _: Empty = params(value)?;
                Self::Stop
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
}
