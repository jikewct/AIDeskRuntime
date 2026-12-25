use aidesk_server::connect;
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use serde_json::Value;
use sqlx::{
    ConnectOptions, MySqlPool,
    mysql::{MySqlConnectOptions, MySqlPoolOptions},
};
use std::{future::Future, str::FromStr};
use tower::ServiceExt;

pub async fn request(
    app: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> Result<(StatusCode, Value)> {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(body) => {
            request = request.header("content-type", "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let response = app.clone().oneshot(request.body(body)?).await?;
    ensure!(
        response
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok())
            == Some("no-store")
    );
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 8192).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

pub async fn post(app: &Router, path: &str, body: Value) -> Result<(StatusCode, Value)> {
    request(app, Method::POST, path, Some(body), None).await
}

pub async fn with_database<F, Fut>(test: F) -> Result<()>
where
    F: FnOnce(MySqlPool, String) -> Fut,
    Fut: Future<Output = Result<()>>,
{
    let _ = tracing_subscriber::fmt()
        .with_env_filter("aidesk_server=debug,sqlx=warn")
        .with_test_writer()
        .try_init();
    let url = std::env::var("AIDESK_TEST_DATABASE_URL")
        .context("set AIDESK_TEST_DATABASE_URL to a dedicated MySQL test instance")?;
    let admin = connect(&url).await?;
    let mut suffix = [0u8; 8];
    getrandom::fill(&mut suffix)?;
    let suffix: String = suffix.iter().map(|byte| format!("{byte:02x}")).collect();
    let database = format!("aidesk_test_{suffix}");
    sqlx::query(&format!(
        "CREATE DATABASE `{database}` CHARACTER SET utf8mb4"
    ))
    .execute(&admin)
    .await?;
    let result = async {
        let options = MySqlConnectOptions::from_str(&url)?.database(&database);
        let database_url = options.to_url_lossy().to_string();
        let pool = MySqlPoolOptions::new()
            .max_connections(5)
            .after_connect(|connection, _| {
                Box::pin(async move {
                    sqlx::query("SET time_zone = '+00:00'")
                        .execute(connection)
                        .await?;
                    Ok(())
                })
            })
            .connect_with(options)
            .await?;
        let result = test(pool.clone(), database_url).await;
        pool.close().await;
        result
    }
    .await;
    let cleanup = sqlx::query(&format!("DROP DATABASE `{database}`"))
        .execute(&admin)
        .await;
    admin.close().await;
    result?;
    cleanup?;
    Ok(())
}
