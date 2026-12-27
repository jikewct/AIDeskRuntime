use crate::ai_service;
use crate::{
    device_api::protocol::validate_code,
    project_service::Operation,
    runtime_api::{ApiError, RuntimeApi},
};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AiWire {
    ai_version: u32,
    operation: ai_service::Operation,
}

fn invalid() -> ApiError {
    ApiError::new("invalid_params", "Invalid project request")
}
fn network() -> ApiError {
    ApiError::new("network_error", "Cannot reach remote project service")
}
fn protocol() -> ApiError {
    ApiError::new("protocol_error", "Invalid project response")
}

impl RuntimeApi {
    pub(crate) async fn project_request(
        &self,
        method: String,
        mut params: Value,
    ) -> Result<Value, ApiError> {
        let fields = params.as_object_mut().ok_or_else(invalid)?;
        let code = fields.remove("device_code");
        let expected = fields.remove("expected_endpoint_id");
        let is_ai = method.starts_with("ai.");
        if code.is_none() && expected.is_some() {
            return Err(invalid());
        }
        let body = json!({"method":method,"params":params});
        let request = if is_ai {
            let operation =
                serde_json::from_value(body).map_err(|_| ai_service::error("invalid_params"))?;
            if code.is_none() {
                return self.ai.execute(operation, None).await;
            }
            serde_json::to_vec(&AiWire {
                ai_version: 1,
                operation,
            })
        } else {
            let op: Operation = serde_json::from_value(body).map_err(|_| invalid())?;
            if code.is_none() {
                return self.projects.execute(op).await;
            }
            serde_json::to_vec(&op)
        }
        .map_err(|_| invalid())?;
        let Some(code) = code else {
            return Err(invalid());
        };
        let code = code.as_str().ok_or_else(invalid)?;
        validate_code(code)?;
        let target = self.devices.resolve_endpoint(code.to_owned()).await?;
        if let Some(expected) = expected
            && expected.as_str().ok_or_else(invalid)? != target
        {
            return Err(ApiError::new("conflict", "Device identity changed"));
        }
        if target == self.devices.identity().endpoint_id {
            return Err(invalid());
        }
        if request.len() > 64 * 1024 {
            return Err(invalid());
        }
        let node = self.devices.node.upgrade().ok_or_else(network)?;
        let response = node
            .request_project(&target, &request)
            .await
            .map_err(|_| network())?;
        let reply: Value = serde_json::from_slice(&response).map_err(|_| protocol())?;
        match (
            reply.get("result"),
            reply.get("error").and_then(Value::as_str),
        ) {
            (Some(value), None) => Ok(value.clone()),
            (None, Some(code)) => Err(match code {
                "forbidden" | "busy" if is_ai => ai_service::error(code),
                "forbidden" => ApiError::new("forbidden", "Remote project access denied"),
                "invalid_params" if is_ai && reply["ai_version"] != 1 => {
                    ai_service::error("unsupported_version")
                }
                "invalid_params" if is_ai => ai_service::error(code),
                "invalid_params" => invalid(),
                "path_unavailable" => {
                    ApiError::new("path_unavailable", "Remote directory unavailable")
                }
                "not_found" => ApiError::new("not_found", "Project or AI session not found"),
                "project_store_error" => {
                    ApiError::new("project_store_error", "Remote project index unavailable")
                }
                "response_too_large" => {
                    ApiError::new("response_too_large", "Remote response too large")
                }
                "busy" => ApiError::new("busy", "Remote project is busy"),
                "provider_mismatch"
                | "provider_unavailable"
                | "provider_auth_required"
                | "resume_unavailable"
                | "transcript_error"
                | "provider_error"
                | "approval_required"
                | "conflict"
                | "unsupported_version"
                    if is_ai =>
                {
                    ai_service::error(code)
                }
                _ => protocol(),
            }),
            _ => Err(protocol()),
        }
    }
}

/// The wire type cannot express forwarding, device requests or shell commands.
pub(crate) async fn receive(
    service: Option<&Arc<RuntimeApi>>,
    allowed: bool,
    allow_ai: bool,
    peer: String,
    bytes: Vec<u8>,
) -> Vec<u8> {
    let result = async {
        if !allowed {
            return Err(ApiError::new("forbidden", "Project access denied"));
        }
        let service = service.ok_or_else(network)?;
        if let Ok(wire) = serde_json::from_slice::<AiWire>(&bytes) {
            if !allow_ai {
                return Err(ai_service::error("forbidden"));
            }
            if wire.ai_version != 1 {
                return Err(ai_service::error("unsupported_version"));
            }
            return service
                .ai
                .execute(wire.operation, Some(Arc::from(peer)))
                .await;
        }
        let op: Operation = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        service.projects.execute(op).await
    }
    .await;
    let reply = match result {
        Ok(value) => json!({"result":value}),
        Err(error) => json!({"error":error.code,"ai_version":1}),
    };
    let bytes = reply.to_string().into_bytes();
    if bytes.len() > crate::ipc::LIMIT {
        br#"{"error":"response_too_large"}"#.to_vec()
    } else {
        bytes
    }
}
