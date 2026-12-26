use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, StatusCode},
    routing::{delete, get, post},
};
use iroh_base::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use sqlx::{MySql, Transaction};

use crate::{AppState, authenticated_user, bearer, error::ApiError};

const CHALLENGE_TTL: u32 = 300;
// Keep legacy account-scoped heartbeats working during a rolling upgrade.
pub(crate) const PRESENCE_COLUMNS: &str = "DATE_FORMAT(GREATEST(COALESCE(d.last_seen_at, b.last_seen_at), COALESCE(b.last_seen_at, d.last_seen_at)), '%Y-%m-%dT%H:%i:%s.%fZ') AS last_seen_at, COALESCE(d.last_seen_at > TIMESTAMPADD(SECOND, -90, UTC_TIMESTAMP(6)), 0) OR COALESCE(b.last_seen_at > TIMESTAMPADD(SECOND, -90, UTC_TIMESTAMP(6)) AND EXISTS (SELECT 1 FROM sessions ps JOIN users pu ON pu.id=ps.user_id WHERE ps.token_hash=b.heartbeat_session_hash AND ps.user_id=b.user_id AND ps.revoked_at IS NULL AND ps.expires_at > UTC_TIMESTAMP(6) AND pu.status='active'), 0) AS online";
fn columns() -> String {
    format!(
        "d.id, d.device_code, d.endpoint_id, d.name, d.platform, d.runtime_version, DATE_FORMAT(d.created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at, DATE_FORMAT(b.bound_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS bound_at, {PRESENCE_COLUMNS}"
    )
}

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/devices/challenges", post(challenge))
        .route("/api/v1/devices/register", post(register))
        .route("/api/v1/devices", get(list))
        .route("/api/v1/devices/{device_code}", get(detail).patch(rename))
        .route("/api/v1/devices/{device_code}/binding", delete(unbind))
        .route(
            "/api/v1/devices/{device_code}/heartbeat/challenges",
            post(heartbeat_challenge),
        )
        .route("/api/v1/devices/{device_code}/heartbeat", post(heartbeat))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChallengeRequest {
    endpoint_id: String,
}

#[derive(Serialize)]
struct ChallengeResponse {
    challenge_id: String,
    message: String,
    expires_in: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RegisterRequest {
    challenge_id: String,
    signature: String,
    name: String,
    platform: String,
    runtime_version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameRequest {
    name: String,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Page {
    after_id: Option<u64>,
    limit: Option<u32>,
}

#[derive(Serialize)]
struct DevicePage {
    devices: Vec<Device>,
    next_cursor: Option<String>,
}

#[derive(sqlx::FromRow)]
struct DeviceRow {
    id: u64,
    device_code: String,
    endpoint_id: Vec<u8>,
    name: String,
    platform: String,
    runtime_version: String,
    created_at: String,
    bound_at: Option<String>,
    last_seen_at: Option<String>,
    online: bool,
}

#[derive(Serialize)]
struct Device {
    id: String,
    device_code: String,
    endpoint_id: String,
    name: String,
    platform: String,
    runtime_version: String,
    created_at: String,
    bound_at: Option<String>,
    last_seen_at: Option<String>,
    online: bool,
}

impl From<DeviceRow> for Device {
    fn from(row: DeviceRow) -> Self {
        Self {
            id: row.id.to_string(),
            device_code: row.device_code,
            endpoint_id: hex(&row.endpoint_id),
            name: row.name,
            platform: row.platform,
            runtime_version: row.runtime_version,
            created_at: row.created_at,
            bound_at: row.bound_at,
            last_seen_at: row.last_seen_at,
            online: row.online,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn parse_hex<const N: usize>(value: &str) -> Result<[u8; N], ApiError> {
    if value.len() != N * 2 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::bad_request(
            "Invalid hexadecimal encoding or length",
        ));
    }
    let mut bytes = [0; N];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .map_err(|_| ApiError::bad_request("Invalid hexadecimal encoding"))?;
    }
    Ok(bytes)
}

fn json<T>(body: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    body.map(|Json(body)| body)
        .map_err(|_| ApiError::bad_request("Invalid JSON fields"))
}

fn text(value: &str, max: usize) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty() || value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "Text is empty, too long or contains control characters",
        ));
    }
    Ok(value.to_owned())
}

fn code(value: &str) -> Result<(), ApiError> {
    if value.len() != 10 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ApiError::bad_request(
            "Device code must contain exactly 10 digits",
        ));
    }
    Ok(())
}

fn message(challenge: &str, user: u64, endpoint: &str) -> String {
    format!("aidesk/device-registration/v1\n{challenge}\n{user}\n{endpoint}")
}

async fn optional_user(state: &AppState, headers: &HeaderMap) -> Result<Option<u64>, ApiError> {
    if headers.contains_key(axum::http::header::AUTHORIZATION) {
        Ok(Some(authenticated_user(state, &bearer(headers)?).await?.id))
    } else {
        Ok(None)
    }
}

// Device-only replies expose no account membership or binding metadata.
async fn local_device(
    transaction: &mut Transaction<'_, MySql>,
    id: u64,
) -> Result<Device, ApiError> {
    Ok(sqlx::query_as::<_, DeviceRow>("SELECT id, device_code, endpoint_id, name, platform, runtime_version, DATE_FORMAT(created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at, NULL AS bound_at, DATE_FORMAT(last_seen_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS last_seen_at, COALESCE(last_seen_at > TIMESTAMPADD(SECOND, -90, UTC_TIMESTAMP(6)), 0) AS online FROM devices WHERE id=?")
        .bind(id).fetch_one(&mut **transaction).await?.into())
}

async fn challenge(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ChallengeRequest>, JsonRejection>,
) -> Result<(StatusCode, Json<ChallengeResponse>), ApiError> {
    let user = optional_user(&state, &headers).await?;
    let request = json(body)?;
    let endpoint = parse_hex::<32>(&request.endpoint_id)?;
    PublicKey::from_bytes(&endpoint)
        .map_err(|_| ApiError::bad_request("Invalid EndpointId public key"))?;
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| ApiError::internal())?;
    let challenge_id = hex(&random);
    let message = match user {
        Some(user) => message(&challenge_id, user, &hex(&endpoint)),
        None => format!(
            "aidesk/device-registration/v2\n{challenge_id}\n{}",
            hex(&endpoint)
        ),
    };
    sqlx::query("INSERT INTO device_challenges (id, user_id, endpoint_id, message, expires_at) VALUES (?, ?, ?, ?, TIMESTAMPADD(SECOND, ?, UTC_TIMESTAMP(6)))")
        .bind(random.as_slice()).bind(user).bind(endpoint.as_slice()).bind(&message).bind(CHALLENGE_TTL)
        .execute(&state.pool).await?;
    cleanup_challenges(&state).await;
    Ok((
        StatusCode::CREATED,
        Json(ChallengeResponse {
            challenge_id,
            message,
            expires_in: CHALLENGE_TTL,
        }),
    ))
}

async fn owned_device(
    transaction: &mut Transaction<'_, MySql>,
    id: u64,
    user: u64,
) -> Result<Device, ApiError> {
    Ok(sqlx::query_as::<_, DeviceRow>(&format!("SELECT {} FROM devices d JOIN user_devices b ON b.device_id = d.id WHERE d.id = ? AND b.user_id = ?", columns()))
        .bind(id).bind(user).fetch_one(&mut **transaction).await?.into())
}

async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<RegisterRequest>, JsonRejection>,
) -> Result<Json<Device>, ApiError> {
    let user = optional_user(&state, &headers).await?;
    let request = json(body)?;
    let challenge_id = parse_hex::<32>(&request.challenge_id)?;
    let signature = Signature::from_bytes(&parse_hex::<64>(&request.signature)?);
    let name = text(&request.name, 64)?;
    let platform = text(&request.platform, 16)?.to_ascii_lowercase();
    if ![
        "windows", "macos", "linux", "android", "ios", "ohos", "unknown",
    ]
    .contains(&platform.as_str())
    {
        return Err(ApiError::bad_request("Unsupported platform"));
    }
    let version = text(&request.runtime_version, 64)?;
    let mut transaction = state.pool.begin().await?;
    let (endpoint, message): (Vec<u8>, String) = sqlx::query_as("SELECT endpoint_id, message FROM device_challenges WHERE id = ? AND user_id <=> ? AND purpose='registration' AND used_at IS NULL AND expires_at > UTC_TIMESTAMP(6) FOR UPDATE")
        .bind(challenge_id.as_slice()).bind(user).fetch_optional(&mut *transaction).await?
        .ok_or_else(ApiError::invalid_challenge)?;
    let endpoint_array: [u8; 32] = endpoint
        .as_slice()
        .try_into()
        .map_err(|_| ApiError::internal())?;
    let public = PublicKey::from_bytes(&endpoint_array).map_err(|_| ApiError::internal())?;
    public
        .verify(message.as_bytes(), &signature)
        .map_err(|_| ApiError::invalid_proof())?;

    let mut device_id = None;
    for _ in 0..5 {
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|_| ApiError::internal())?;
        let device_code = format!("{:010}", u64::from_be_bytes(random) % 10_000_000_000);
        // Both a repeated EndpointId and a rare code collision return a locked
        // existing row. Check its identity before using it or retrying the code.
        let result = sqlx::query("INSERT INTO devices (device_code, endpoint_id, name, platform, runtime_version) VALUES (?, ?, ?, ?, ?) ON DUPLICATE KEY UPDATE id = LAST_INSERT_ID(id)")
            .bind(device_code).bind(&endpoint).bind(&name).bind(&platform).bind(&version)
            .execute(&mut *transaction).await?;
        let candidate = result.last_insert_id();
        let found: Vec<u8> =
            sqlx::query_scalar("SELECT endpoint_id FROM devices WHERE id = ? FOR UPDATE")
                .bind(candidate)
                .fetch_one(&mut *transaction)
                .await?;
        if found == endpoint {
            device_id = Some(candidate);
            break;
        }
    }
    let device_id = device_id.ok_or_else(ApiError::internal)?;
    if let Some(user) = user {
        let owner: Option<u64> =
            sqlx::query_scalar("SELECT user_id FROM user_devices WHERE device_id = ? FOR UPDATE")
                .bind(device_id)
                .fetch_optional(&mut *transaction)
                .await?;
        match owner {
            Some(owner) if owner != user => return Err(ApiError::device_owned()),
            Some(_) => {}
            None => {
                sqlx::query("INSERT INTO user_devices (device_id, user_id) VALUES (?, ?)")
                    .bind(device_id)
                    .bind(user)
                    .execute(&mut *transaction)
                    .await?;
            }
        }
    }
    // Anonymous re-enrollment must preserve an owner's chosen device name.
    sqlx::query("UPDATE devices SET name = IF(? IS NULL, name, ?), platform = ?, runtime_version = ? WHERE id = ?")
        .bind(user)
        .bind(name)
        .bind(platform)
        .bind(version)
        .bind(device_id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE device_challenges SET used_at = UTC_TIMESTAMP(6) WHERE id = ?")
        .bind(challenge_id.as_slice())
        .execute(&mut *transaction)
        .await?;
    let device = match user {
        Some(user) => owned_device(&mut transaction, device_id, user).await?,
        None => local_device(&mut transaction, device_id).await?,
    };
    transaction.commit().await?;
    Ok(Json(device))
}

async fn list(
    State(state): State<AppState>,
    headers: HeaderMap,
    page: Result<Query<Page>, QueryRejection>,
) -> Result<Json<DevicePage>, ApiError> {
    let user = authenticated_user(&state, &bearer(&headers)?).await?;
    let Query(page) = page.map_err(|_| ApiError::bad_request("Invalid pagination parameters"))?;
    let limit = page.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::bad_request("limit must be 1-100"));
    }
    let rows = sqlx::query_as::<_, DeviceRow>(&format!("SELECT {} FROM devices d JOIN user_devices b ON b.device_id = d.id WHERE b.user_id = ? AND d.id > ? ORDER BY d.id LIMIT ?", columns()))
        .bind(user.id).bind(page.after_id.unwrap_or(0)).bind(limit + 1).fetch_all(&state.pool).await?;
    let more = rows.len() > limit as usize;
    let devices: Vec<Device> = rows
        .into_iter()
        .take(limit as usize)
        .map(Into::into)
        .collect();
    let next_cursor = if more {
        devices.last().map(|device| device.id.clone())
    } else {
        None
    };
    Ok(Json(DevicePage {
        devices,
        next_cursor,
    }))
}

async fn detail(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(device_code): Path<String>,
) -> Result<Json<Device>, ApiError> {
    let user = authenticated_user(&state, &bearer(&headers)?).await?;
    code(&device_code)?;
    let row = sqlx::query_as::<_, DeviceRow>(&format!("SELECT {} FROM devices d JOIN user_devices b ON b.device_id = d.id WHERE d.device_code = ? AND b.user_id = ?", columns()))
        .bind(device_code).bind(user.id).fetch_optional(&state.pool).await?.ok_or_else(ApiError::device_not_found)?;
    Ok(Json(row.into()))
}

// Keep the same lock order as register: device first, then its binding.
async fn lock_owned(
    transaction: &mut Transaction<'_, MySql>,
    device_code: &str,
    user: u64,
) -> Result<u64, ApiError> {
    code(device_code)?;
    let id: u64 = sqlx::query_scalar("SELECT id FROM devices WHERE device_code = ? FOR UPDATE")
        .bind(device_code)
        .fetch_optional(&mut **transaction)
        .await?
        .ok_or_else(ApiError::device_not_found)?;
    let owner: Option<u64> =
        sqlx::query_scalar("SELECT user_id FROM user_devices WHERE device_id = ? FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut **transaction)
            .await?;
    if owner != Some(user) {
        return Err(ApiError::device_not_found());
    }
    Ok(id)
}

async fn rename(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(device_code): Path<String>,
    body: Result<Json<RenameRequest>, JsonRejection>,
) -> Result<Json<Device>, ApiError> {
    let user = authenticated_user(&state, &bearer(&headers)?).await?;
    let name = text(&json(body)?.name, 64)?;
    let mut transaction = state.pool.begin().await?;
    let id = lock_owned(&mut transaction, &device_code, user.id).await?;
    sqlx::query("UPDATE devices SET name = ? WHERE id = ?")
        .bind(name)
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    let device = owned_device(&mut transaction, id, user.id).await?;
    transaction.commit().await?;
    Ok(Json(device))
}

async fn unbind(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(device_code): Path<String>,
) -> Result<StatusCode, ApiError> {
    let user = authenticated_user(&state, &bearer(&headers)?).await?;
    let mut transaction = state.pool.begin().await?;
    let id = lock_owned(&mut transaction, &device_code, user.id).await?;
    sqlx::query("DELETE FROM user_devices WHERE device_id = ? AND user_id = ?")
        .bind(id)
        .bind(user.id)
        .execute(&mut *transaction)
        .await?;
    transaction.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn heartbeat_challenge(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(device_code): Path<String>,
) -> Result<(StatusCode, Json<ChallengeResponse>), ApiError> {
    if !headers.contains_key(axum::http::header::AUTHORIZATION) {
        return presence_challenge(state, device_code).await;
    }
    let user = authenticated_user(&state, &bearer(&headers)?).await?;
    let mut transaction = state.pool.begin().await?;
    let id = lock_owned(&mut transaction, &device_code, user.id).await?;
    let endpoint: Vec<u8> = sqlx::query_scalar("SELECT endpoint_id FROM devices WHERE id=?")
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?;
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| ApiError::internal())?;
    let challenge_id = hex(&random);
    let message = format!(
        "aidesk/device-heartbeat/v1\n{challenge_id}\n{}\n{device_code}\n{}",
        user.id,
        hex(&endpoint)
    );
    sqlx::query("INSERT INTO device_challenges (id,user_id,endpoint_id,message,purpose,binding_generation,expires_at) SELECT ?,?,?,?,'heartbeat',binding_generation,TIMESTAMPADD(SECOND,60,UTC_TIMESTAMP(6)) FROM user_devices WHERE device_id=?")
        .bind(random.as_slice()).bind(user.id).bind(endpoint).bind(&message).bind(id).execute(&mut *transaction).await?;
    transaction.commit().await?;
    // Bound cleanup work; expired heartbeat challenges cannot be consumed.
    if let Err(error) = sqlx::query("DELETE FROM device_challenges WHERE purpose='heartbeat' AND expires_at < UTC_TIMESTAMP(6) LIMIT 100").execute(&state.pool).await {
        tracing::warn!(%error, "heartbeat challenge cleanup failed");
    }
    Ok((
        StatusCode::CREATED,
        Json(ChallengeResponse {
            challenge_id,
            message,
            expires_in: 60,
        }),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HeartbeatRequest {
    challenge_id: String,
    signature: String,
}

async fn heartbeat(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(device_code): Path<String>,
    body: Result<Json<HeartbeatRequest>, JsonRejection>,
) -> Result<Json<Device>, ApiError> {
    if !headers.contains_key(axum::http::header::AUTHORIZATION) {
        return presence(state, device_code, json(body)?).await;
    }
    let hash = bearer(&headers)?;
    let user = authenticated_user(&state, &hash).await?;
    let request = json(body)?;
    let challenge_id = parse_hex::<32>(&request.challenge_id)?;
    let signature = Signature::from_bytes(&parse_hex::<64>(&request.signature)?);
    let mut transaction = state.pool.begin().await?;
    let id = lock_owned(&mut transaction, &device_code, user.id).await?;
    let endpoint: Vec<u8> = sqlx::query_scalar("SELECT endpoint_id FROM devices WHERE id=?")
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?;
    let message: String = sqlx::query_scalar("SELECT message FROM device_challenges WHERE id=? AND user_id=? AND endpoint_id=? AND purpose='heartbeat' AND binding_generation=(SELECT binding_generation FROM user_devices WHERE device_id=?) AND used_at IS NULL AND expires_at > UTC_TIMESTAMP(6) FOR UPDATE")
        .bind(challenge_id.as_slice()).bind(user.id).bind(&endpoint).bind(id).fetch_optional(&mut *transaction).await?.ok_or_else(ApiError::invalid_challenge)?;
    let bytes: [u8; 32] = endpoint
        .as_slice()
        .try_into()
        .map_err(|_| ApiError::internal())?;
    PublicKey::from_bytes(&bytes)
        .map_err(|_| ApiError::internal())?
        .verify(message.as_bytes(), &signature)
        .map_err(|_| ApiError::invalid_proof())?;
    sqlx::query("UPDATE user_devices SET last_seen_at=UTC_TIMESTAMP(6), heartbeat_session_hash=? WHERE device_id=? AND user_id=?")
        .bind(hash).bind(id).bind(user.id).execute(&mut *transaction).await?;
    sqlx::query("UPDATE device_challenges SET used_at=UTC_TIMESTAMP(6) WHERE id=?")
        .bind(challenge_id.as_slice())
        .execute(&mut *transaction)
        .await?;
    let device = owned_device(&mut transaction, id, user.id).await?;
    transaction.commit().await?;
    Ok(Json(device))
}

async fn cleanup_challenges(state: &AppState) {
    if let Err(error) =
        sqlx::query("DELETE FROM device_challenges WHERE expires_at < UTC_TIMESTAMP(6) LIMIT 100")
            .execute(&state.pool)
            .await
    {
        tracing::warn!(%error, "device challenge cleanup failed");
    }
}

async fn presence_challenge(
    state: AppState,
    device_code: String,
) -> Result<(StatusCode, Json<ChallengeResponse>), ApiError> {
    code(&device_code)?;
    let endpoint: Vec<u8> =
        sqlx::query_scalar("SELECT endpoint_id FROM devices WHERE device_code=?")
            .bind(&device_code)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(ApiError::device_not_found)?;
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| ApiError::internal())?;
    let challenge_id = hex(&random);
    let message = format!(
        "aidesk/device-heartbeat/v2\n{challenge_id}\n{device_code}\n{}",
        hex(&endpoint)
    );
    sqlx::query("INSERT INTO device_challenges (id,user_id,endpoint_id,message,purpose,expires_at) VALUES (?,NULL,?,?,'presence',TIMESTAMPADD(SECOND,60,UTC_TIMESTAMP(6)))")
        .bind(random.as_slice()).bind(&endpoint).bind(&message).execute(&state.pool).await?;
    cleanup_challenges(&state).await;
    Ok((
        StatusCode::CREATED,
        Json(ChallengeResponse {
            challenge_id,
            message,
            expires_in: 60,
        }),
    ))
}

async fn presence(
    state: AppState,
    device_code: String,
    request: HeartbeatRequest,
) -> Result<Json<Device>, ApiError> {
    code(&device_code)?;
    let challenge_id = parse_hex::<32>(&request.challenge_id)?;
    let signature = Signature::from_bytes(&parse_hex::<64>(&request.signature)?);
    let mut transaction = state.pool.begin().await?;
    let (id, endpoint): (u64, Vec<u8>) =
        sqlx::query_as("SELECT id,endpoint_id FROM devices WHERE device_code=? FOR UPDATE")
            .bind(&device_code)
            .fetch_optional(&mut *transaction)
            .await?
            .ok_or_else(ApiError::device_not_found)?;
    let message: String = sqlx::query_scalar("SELECT message FROM device_challenges WHERE id=? AND user_id IS NULL AND endpoint_id=? AND purpose='presence' AND used_at IS NULL AND expires_at > UTC_TIMESTAMP(6) FOR UPDATE")
        .bind(challenge_id.as_slice()).bind(&endpoint).fetch_optional(&mut *transaction).await?.ok_or_else(ApiError::invalid_challenge)?;
    let bytes: [u8; 32] = endpoint
        .as_slice()
        .try_into()
        .map_err(|_| ApiError::internal())?;
    PublicKey::from_bytes(&bytes)
        .map_err(|_| ApiError::internal())?
        .verify(message.as_bytes(), &signature)
        .map_err(|_| ApiError::invalid_proof())?;
    sqlx::query("UPDATE devices SET last_seen_at=UTC_TIMESTAMP(6) WHERE id=?")
        .bind(id)
        .execute(&mut *transaction)
        .await?;
    sqlx::query("UPDATE device_challenges SET used_at=UTC_TIMESTAMP(6) WHERE id=?")
        .bind(challenge_id.as_slice())
        .execute(&mut *transaction)
        .await?;
    let device = local_device(&mut transaction, id).await?;
    transaction.commit().await?;
    Ok(Json(device))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_and_metadata_are_validated() {
        assert_eq!(parse_hex::<2>("aB09").ok(), Some([0xab, 9]));
        for value in ["abc", "zz00", "中文"] {
            assert!(parse_hex::<2>(value).is_err());
        }
        assert!(code("0123456789").is_ok());
        assert!(code("123").is_err());
        assert!(text(" ", 64).is_err());
        assert!(text("a\nb", 64).is_err());
        assert_eq!(text(" 工作电脑 ", 64).ok().as_deref(), Some("工作电脑"));
    }

    #[test]
    fn proof_message_has_explicit_account_and_device_context() {
        let key = iroh_base::SecretKey::from_bytes(&[7; 32]);
        let endpoint = hex(key.public().as_bytes());
        let original = message("challenge", 1, &endpoint);
        let signature = key.sign(original.as_bytes());
        assert!(key.public().verify(original.as_bytes(), &signature).is_ok());
        assert!(
            key.public()
                .verify(message("challenge", 2, &endpoint).as_bytes(), &signature)
                .is_err()
        );
    }
}
