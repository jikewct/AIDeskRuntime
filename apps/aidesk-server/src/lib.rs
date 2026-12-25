mod admin;
mod devices;
mod error;
mod password;

use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use error::ApiError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{MySqlPool, mysql::MySqlPoolOptions};
use tokio::sync::Semaphore;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");
const USER_COLUMNS: &str = "id, username, password_hash, role, status, DATE_FORMAT(created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at";

#[derive(Clone)]
pub struct AppState {
    pool: MySqlPool,
    session_ttl_seconds: u32,
    dummy_hash: Arc<str>,
    password_slots: Arc<Semaphore>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    username: String,
    password: String,
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: u64,
    username: String,
    password_hash: String,
    role: String,
    status: String,
    created_at: String,
}

#[derive(Serialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub role: String,
    pub status: String,
    pub created_at: String,
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        Self {
            id: row.id.to_string(),
            username: row.username,
            role: row.role,
            status: row.status,
            created_at: row.created_at,
        }
    }
}

#[derive(Serialize)]
struct LoginResponse {
    access_token: String,
    token_type: &'static str,
    expires_in: u32,
    user: User,
}

pub async fn connect(database_url: &str) -> Result<MySqlPool> {
    MySqlPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SET time_zone = '+00:00'")
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect(database_url)
        .await
        .context("connect to MySQL")
}

pub async fn migrate(pool: &MySqlPool) -> Result<()> {
    MIGRATOR
        .run(pool)
        .await
        .context("apply database migrations")
}

impl AppState {
    pub async fn new(pool: MySqlPool, session_ttl_seconds: u32) -> Result<Self> {
        ensure!(
            (60..=2_592_000).contains(&session_ttl_seconds),
            "session lifetime must be 60-2592000 seconds"
        );
        let dummy_hash =
            tokio::task::spawn_blocking(|| password::hash("dummy-password-for-timing-only"))
                .await
                .context("password worker failed")??;
        Ok(Self {
            pool,
            session_ttl_seconds,
            dummy_hash: dummy_hash.into(),
            password_slots: Arc::new(Semaphore::new(4)),
        })
    }

    async fn hash(&self, password: String) -> Result<String, ApiError> {
        let permit = self
            .password_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::busy())?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            password::hash(&password)
        })
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|error| {
            tracing::error!(%error, "password hashing failed");
            ApiError::internal()
        })
    }

    async fn verify(&self, password: String, hash: String) -> Result<bool, ApiError> {
        let permit = self
            .password_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::busy())?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            password::verify(&password, &hash)
        })
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|error| {
            tracing::error!(%error, "password verification failed");
            ApiError::internal()
        })
    }

    async fn create_user(
        &self,
        username: String,
        password: String,
        role: &str,
    ) -> Result<User, ApiError> {
        let username = password::normalize_username(&username).map_err(ApiError::bad_request)?;
        password::validate_password(&password).map_err(ApiError::bad_request)?;
        let hash = self.hash(password).await?;
        let mut transaction = self.pool.begin().await?;
        let result =
            sqlx::query("INSERT INTO users (username, password_hash, role) VALUES (?, ?, ?)")
                .bind(&username)
                .bind(hash)
                .bind(role)
                .execute(&mut *transaction)
                .await
                .map_err(|error| {
                    if error
                        .as_database_error()
                        .is_some_and(|e| e.is_unique_violation())
                    {
                        ApiError::conflict()
                    } else {
                        error.into()
                    }
                })?;
        let user =
            sqlx::query_as::<_, UserRow>(&format!("SELECT {USER_COLUMNS} FROM users WHERE id = ?"))
                .bind(result.last_insert_id())
                .fetch_one(&mut *transaction)
                .await?;
        transaction.commit().await?;
        Ok(user.into())
    }

    pub async fn create_admin(&self, username: String, password: String) -> Result<User> {
        self.create_user(username, password, "admin")
            .await
            .map_err(|error| {
                anyhow::anyhow!("administrator creation failed ({})", error.public_message())
            })
    }

    /// Idempotent deployment bootstrap. Never changes an existing account.
    pub async fn bootstrap_admin(&self, username: String, password: String) -> Result<User> {
        let username = password::normalize_username(&username).map_err(anyhow::Error::msg)?;
        password::validate_password(&password).map_err(anyhow::Error::msg)?;
        let existing = sqlx::query_as::<_, UserRow>(&format!(
            "SELECT {USER_COLUMNS} FROM users WHERE username=?"
        ))
        .bind(&username)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(row) = existing {
            ensure!(
                row.role == "admin" && row.status == "active",
                "bootstrap account exists but is not an active administrator"
            );
            let valid = self
                .verify(password, row.password_hash.clone())
                .await
                .map_err(|_| anyhow::anyhow!("bootstrap password verification failed"))?;
            ensure!(
                valid,
                "bootstrap credentials differ from the existing administrator"
            );
            return Ok(row.into());
        }
        self.create_admin(username, password).await
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(|| async { Json(serde_health()) }))
        .route("/ready", get(ready))
        .route("/api/v1/auth/register", post(register))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/me", get(me))
        .route("/api/v1/auth/logout", post(logout))
        .merge(devices::routes())
        .merge(admin::routes())
        .fallback(|| async { (StatusCode::NOT_FOUND, "Not found") })
        .layer(DefaultBodyLimit::max(4096))
        .layer(middleware::from_fn(no_store))
        .with_state(state)
}

async fn ready(
    State(state): State<AppState>,
) -> Result<Json<std::collections::BTreeMap<&'static str, &'static str>>, ApiError> {
    sqlx::query("SELECT 1").execute(&state.pool).await?;
    Ok(Json(serde_health()))
}

fn serde_health() -> std::collections::BTreeMap<&'static str, &'static str> {
    [("status", "ok")].into()
}

async fn no_store(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}

fn credentials(body: Result<Json<Credentials>, JsonRejection>) -> Result<Credentials, ApiError> {
    body.map(|Json(body)| body)
        .map_err(|_| ApiError::bad_request("Expected JSON username and password"))
}

async fn register(
    State(state): State<AppState>,
    body: Result<Json<Credentials>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let body = credentials(body)?;
    let user = state
        .create_user(body.username, body.password, "user")
        .await?;
    Ok((StatusCode::CREATED, Json(user)))
}

async fn login(
    State(state): State<AppState>,
    body: Result<Json<Credentials>, JsonRejection>,
) -> Result<Json<LoginResponse>, ApiError> {
    login_for_role(state, body, false).await
}

async fn login_for_role(
    state: AppState,
    body: Result<Json<Credentials>, JsonRejection>,
    admin_only: bool,
) -> Result<Json<LoginResponse>, ApiError> {
    let body = credentials(body)?;
    let username =
        password::normalize_username(&body.username).map_err(|_| ApiError::unauthorized())?;
    password::validate_password(&body.password).map_err(|_| ApiError::unauthorized())?;
    let row = sqlx::query_as::<_, UserRow>(&format!(
        "SELECT {USER_COLUMNS} FROM users WHERE username = ?"
    ))
    .bind(username)
    .fetch_optional(&state.pool)
    .await?;
    let hash = row
        .as_ref()
        .map(|row| row.password_hash.clone())
        .unwrap_or_else(|| state.dummy_hash.to_string());
    let valid = state.verify(body.password, hash).await?;
    let row = row
        .filter(|row| valid && row.status == "active")
        .ok_or_else(ApiError::unauthorized)?;
    if admin_only && row.role != "admin" {
        return Err(ApiError::forbidden());
    }
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|_| ApiError::internal())?;
    let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let hash = token_hash(&token);
    sqlx::query("INSERT INTO sessions (user_id, token_hash, expires_at) VALUES (?, ?, TIMESTAMPADD(SECOND, ?, UTC_TIMESTAMP(6)))")
        .bind(row.id).bind(hash).bind(state.session_ttl_seconds).execute(&state.pool).await?;
    Ok(Json(LoginResponse {
        access_token: token,
        token_type: "Bearer",
        expires_in: state.session_ttl_seconds,
        user: row.into(),
    }))
}

fn token_hash(token: &str) -> Vec<u8> {
    Sha256::digest(token.as_bytes()).to_vec()
}

fn bearer(headers: &HeaderMap) -> Result<Vec<u8>, ApiError> {
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(ApiError::unauthorized)?;
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(ApiError::unauthorized());
    }
    Ok(token_hash(token))
}

async fn authenticated_user(state: &AppState, token_hash: &[u8]) -> Result<UserRow, ApiError> {
    sqlx::query_as::<_, UserRow>("SELECT u.id, u.username, u.password_hash, u.role, u.status, DATE_FORMAT(u.created_at, '%Y-%m-%dT%H:%i:%s.%fZ') AS created_at FROM users u JOIN sessions s ON s.user_id = u.id WHERE s.token_hash = ? AND s.revoked_at IS NULL AND s.expires_at > UTC_TIMESTAMP(6) AND u.status = 'active'")
        .bind(token_hash).fetch_optional(&state.pool).await?.ok_or_else(ApiError::unauthorized)
}

async fn me(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<User>, ApiError> {
    let hash = bearer(&headers)?;
    Ok(Json(authenticated_user(&state, &hash).await?.into()))
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<StatusCode, ApiError> {
    let hash = bearer(&headers)?;
    authenticated_user(&state, &hash).await?;
    sqlx::query("UPDATE sessions SET revoked_at = UTC_TIMESTAMP(6) WHERE token_hash = ? AND revoked_at IS NULL")
        .bind(hash).execute(&state.pool).await?;
    Ok(StatusCode::NO_CONTENT)
}
