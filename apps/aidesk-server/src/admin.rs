use axum::{
    Json, Router,
    extract::{
        Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};

use crate::{AppState, Credentials, LoginResponse, authenticated_user, bearer, error::ApiError};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin", get(|| async { Redirect::permanent("/admin/") }))
        .route(
            "/admin/",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../web/index.html"),
                )
            }),
        )
        .route(
            "/admin/app.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../web/app.js"),
                )
            }),
        )
        .route(
            "/admin/style.css",
            get(|| async { asset("text/css; charset=utf-8", include_str!("../web/style.css")) }),
        )
        .route("/api/v1/admin/login", post(login))
        .route("/api/v1/admin/users", get(users))
        .route("/api/v1/admin/devices", get(devices))
}

fn asset(content_type: &'static str, body: &'static str) -> Response {
    let mut response = ([(header::CONTENT_TYPE, content_type)], body).into_response();
    let headers = response.headers_mut();
    headers.insert("content-security-policy", "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'".parse().unwrap());
    headers.insert("x-content-type-options", "nosniff".parse().unwrap());
    headers.insert("x-frame-options", "DENY".parse().unwrap());
    headers.insert("referrer-policy", "no-referrer".parse().unwrap());
    response
}

async fn login(
    State(state): State<AppState>,
    body: Result<Json<Credentials>, JsonRejection>,
) -> Result<Json<LoginResponse>, ApiError> {
    crate::login_for_role(state, body, true).await
}

async fn authorize(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let user = authenticated_user(state, &bearer(headers)?).await?;
    if user.role != "admin" {
        return Err(ApiError::forbidden());
    }
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Page {
    after_id: Option<u64>,
    limit: Option<u32>,
}

impl Page {
    fn limit(&self) -> Result<u32, ApiError> {
        let limit = self.limit.unwrap_or(25);
        if !(1..=100).contains(&limit) {
            return Err(ApiError::bad_request("limit must be 1-100"));
        }
        Ok(limit)
    }
}

#[derive(Serialize)]
struct UserPage {
    users: Vec<AdminUser>,
    next_cursor: Option<String>,
}

#[derive(sqlx::FromRow, Serialize)]
struct AdminUser {
    id: String,
    username: String,
    role: String,
    status: String,
    device_count: i64,
    created_at: String,
}

async fn users(
    State(state): State<AppState>,
    headers: HeaderMap,
    page: Result<Query<Page>, QueryRejection>,
) -> Result<Json<UserPage>, ApiError> {
    authorize(&state, &headers).await?;
    let Query(page) = page.map_err(|_| ApiError::bad_request("Invalid pagination parameters"))?;
    let limit = page.limit()?;
    let mut users = sqlx::query_as::<_, AdminUser>("SELECT CAST(u.id AS CHAR) AS id, u.username, u.role, u.status, (SELECT COUNT(*) FROM user_devices b WHERE b.user_id=u.id) AS device_count, DATE_FORMAT(u.created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at FROM users u WHERE u.id > ? ORDER BY u.id LIMIT ?")
        .bind(page.after_id.unwrap_or(0)).bind(limit + 1).fetch_all(&state.pool).await?;
    let next_cursor = if users.len() > limit as usize {
        users.truncate(limit as usize);
        users.last().map(|u| u.id.clone())
    } else {
        None
    };
    Ok(Json(UserPage { users, next_cursor }))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct DeviceQuery {
    after_id: Option<u64>,
    limit: Option<u32>,
    user_id: Option<u64>,
}

#[derive(sqlx::FromRow, Serialize)]
struct AdminDevice {
    id: String,
    device_code: String,
    endpoint_id: String,
    name: String,
    platform: String,
    runtime_version: String,
    owner_id: Option<String>,
    owner_username: Option<String>,
    created_at: String,
    bound_at: Option<String>,
    last_seen_at: Option<String>,
    online: bool,
}

#[derive(Serialize)]
struct DevicePage {
    devices: Vec<AdminDevice>,
    next_cursor: Option<String>,
}

async fn devices(
    State(state): State<AppState>,
    headers: HeaderMap,
    page: Result<Query<DeviceQuery>, QueryRejection>,
) -> Result<Json<DevicePage>, ApiError> {
    authorize(&state, &headers).await?;
    let Query(page) = page.map_err(|_| ApiError::bad_request("Invalid pagination parameters"))?;
    let limit = Page {
        after_id: page.after_id,
        limit: page.limit,
    }
    .limit()?;
    if page.user_id == Some(0) {
        return Err(ApiError::bad_request("user_id must be positive"));
    }
    let mut query = sqlx::QueryBuilder::<sqlx::MySql>::new(format!(
        "SELECT CAST(d.id AS CHAR) AS id, d.device_code, LOWER(HEX(d.endpoint_id)) AS endpoint_id, d.name, d.platform, d.runtime_version, CAST(u.id AS CHAR) AS owner_id, u.username AS owner_username, DATE_FORMAT(d.created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at, DATE_FORMAT(b.bound_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS bound_at, {} FROM devices d LEFT JOIN user_devices b ON b.device_id=d.id LEFT JOIN users u ON u.id=b.user_id WHERE d.id > ",
        crate::devices::PRESENCE_COLUMNS
    ));
    query.push_bind(page.after_id.unwrap_or(0));
    if let Some(user_id) = page.user_id {
        query.push(" AND b.user_id = ").push_bind(user_id);
    }
    query.push(" ORDER BY d.id LIMIT ").push_bind(limit + 1);
    let mut devices = query
        .build_query_as::<AdminDevice>()
        .fetch_all(&state.pool)
        .await?;
    let next_cursor = if devices.len() > limit as usize {
        devices.truncate(limit as usize);
        devices.last().map(|d| d.id.clone())
    } else {
        None
    };
    Ok(Json(DevicePage {
        devices,
        next_cursor,
    }))
}
