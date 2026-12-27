//! JSON IPC shared by device and project operations.
use crate::{device_api::DeviceApi, project_service::ProjectService};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) struct RuntimeApi {
    pub ai: Arc<crate::ai_service::AIService>,
    pub devices: Arc<DeviceApi>,
    pub projects: Arc<ProjectService>,
}
impl RuntimeApi {
    pub(crate) fn new(devices: Arc<DeviceApi>) -> Self {
        let path = devices.identity().key_path.with_file_name("projects.db");
        let projects = Arc::new(ProjectService::new(path));
        Self {
            ai: Arc::new(crate::ai_service::AIService::new(
                projects.clone(),
                devices.node.clone(),
            )),
            devices,
            projects,
        }
    }
}

pub(crate) const VERSION: u32 = 1;
pub(super) const METHODS: &[&str] = &[
    "ai.connect",
    "ai.subscribe",
    "ai.unsubscribe",
    "ai.providers",
    "ai.models",
    "ai.configure",
    "ai.send",
    "ai.events",
    "ai.status",
    "ai.cancel",
    "project.open",
    "project.list",
    "project.get",
    "project.rename",
    "project.remove",
    "project.session.create",
    "project.session.list",
    "project.session.get",
    "project.session.rename",
    "project.session.remove",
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
    pub(crate) message: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) status: Option<u16>,
}

impl ApiError {
    pub(crate) fn new(code: &'static str, message: &'static str) -> Self {
        Self {
            code,
            message,
            status: None,
        }
    }
}

impl RuntimeApi {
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
            if (request.method.starts_with("project.") || request.method.starts_with("ai."))
                && METHODS.contains(&request.method.as_str())
            {
                return self.project_request(request.method, request.params).await;
            }
            self.devices.dispatch(&request.method, request.params).await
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
