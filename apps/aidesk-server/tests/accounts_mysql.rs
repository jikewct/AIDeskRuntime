mod common;

use aidesk_server::{AppState, migrate, router};
use anyhow::{Context, Result, ensure};
use axum::http::{Method, StatusCode};
use common::{post, request};
use serde_json::json;
use sqlx::MySqlPool;
use std::{
    io::Write,
    process::{Command, Stdio},
};

const PASSWORD: &str = "integration-test-password";

async fn exercise(pool: MySqlPool, database_url: &str) -> Result<()> {
    migrate(&pool).await?;
    migrate(&pool).await?; // Repeated startup must not recreate tables.
    let state = AppState::new(pool.clone(), 3600).await?;
    let app = router(state.clone());

    let (status, _) = post(
        &app,
        "/api/v1/auth/register",
        json!({"username":"alice", "password":"short"}),
    )
    .await?;
    ensure!(status == StatusCode::BAD_REQUEST);
    let (status, _) = post(
        &app,
        "/api/v1/auth/register",
        json!({"username":"alice", "password":PASSWORD, "role":"admin"}),
    )
    .await?;
    ensure!(
        status == StatusCode::BAD_REQUEST,
        "public registration accepted a role override"
    );

    let registration = json!({"username":" Alice ", "password":PASSWORD});
    let (status, user) = post(&app, "/api/v1/auth/register", registration).await?;
    ensure!(status == StatusCode::CREATED, "registration failed: {user}");
    ensure!(user["username"] == "alice" && user["role"] == "user");
    ensure!(
        user["id"].is_string()
            && user["created_at"]
                .as_str()
                .is_some_and(|s| s.ends_with('Z'))
    );
    ensure!(user.get("password_hash").is_none() && user.get("password").is_none());
    let user_id: u64 = user["id"].as_str().context("missing user id")?.parse()?;
    let stored_hash: String = sqlx::query_scalar("SELECT password_hash FROM users WHERE id = ?")
        .bind(user_id)
        .fetch_one(&pool)
        .await?;
    ensure!(stored_hash.starts_with("$argon2id$") && stored_hash != PASSWORD);

    let (status, _) = post(
        &app,
        "/api/v1/auth/register",
        json!({"username":"ALICE", "password":PASSWORD}),
    )
    .await?;
    ensure!(
        status == StatusCode::CONFLICT,
        "case-insensitive duplicate was accepted"
    );
    let concurrent = json!({"username":"concurrent", "password":PASSWORD});
    let (first, second) = tokio::join!(
        post(&app, "/api/v1/auth/register", concurrent.clone()),
        post(&app, "/api/v1/auth/register", concurrent),
    );
    let statuses = [first?.0, second?.0];
    ensure!(statuses.contains(&StatusCode::CREATED) && statuses.contains(&StatusCode::CONFLICT));

    let (_, missing) = post(
        &app,
        "/api/v1/auth/login",
        json!({"username":"missing", "password":PASSWORD}),
    )
    .await?;
    let (status, wrong) = post(
        &app,
        "/api/v1/auth/login",
        json!({"username":"alice", "password":"incorrect-password"}),
    )
    .await?;
    ensure!(
        status == StatusCode::UNAUTHORIZED && missing == wrong,
        "login exposed account existence"
    );
    ensure!(
        request(&app, Method::GET, "/api/v1/auth/me", None, None)
            .await?
            .0
            == StatusCode::UNAUTHORIZED
    );

    let credentials = json!({"username":"ALICE", "password":PASSWORD});
    let (status, login) = post(&app, "/api/v1/auth/login", credentials.clone()).await?;
    ensure!(status == StatusCode::OK && login["expires_in"] == 3600);
    let token = login["access_token"].as_str().context("missing token")?;
    ensure!(token.len() == 64 && login["token_type"] == "Bearer");
    let (_, second_login) = post(&app, "/api/v1/auth/login", credentials.clone()).await?;
    let second_token = second_login["access_token"]
        .as_str()
        .context("missing second token")?;
    ensure!(token != second_token);
    let token_lengths: Vec<i64> =
        sqlx::query_scalar("SELECT OCTET_LENGTH(token_hash) FROM sessions WHERE user_id = ?")
            .bind(user_id)
            .fetch_all(&pool)
            .await?;
    ensure!(
        token_lengths == [32, 32],
        "session storage did not contain fixed-size hashes"
    );

    let (status, me) = request(&app, Method::GET, "/api/v1/auth/me", None, Some(token)).await?;
    ensure!(status == StatusCode::OK && me == user);
    ensure!(
        request(
            &app,
            Method::GET,
            "/api/v1/auth/me",
            None,
            Some(&"0".repeat(64))
        )
        .await?
        .0 == StatusCode::UNAUTHORIZED
    );
    ensure!(
        request(&app, Method::POST, "/api/v1/auth/logout", None, Some(token))
            .await?
            .0
            == StatusCode::NO_CONTENT
    );
    ensure!(
        request(&app, Method::GET, "/api/v1/auth/me", None, Some(token))
            .await?
            .0
            == StatusCode::UNAUTHORIZED
    );
    ensure!(
        request(
            &app,
            Method::GET,
            "/api/v1/auth/me",
            None,
            Some(second_token)
        )
        .await?
        .0 == StatusCode::OK
    );

    sqlx::query("UPDATE sessions SET expires_at = TIMESTAMPADD(SECOND, -1, UTC_TIMESTAMP(6)) WHERE user_id = ?")
        .bind(user_id).execute(&pool).await?;
    ensure!(
        request(
            &app,
            Method::GET,
            "/api/v1/auth/me",
            None,
            Some(second_token)
        )
        .await?
        .0 == StatusCode::UNAUTHORIZED
    );
    let (_, third_login) = post(&app, "/api/v1/auth/login", credentials.clone()).await?;
    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = ?")
        .bind(user_id)
        .execute(&pool)
        .await?;
    ensure!(
        request(
            &app,
            Method::GET,
            "/api/v1/auth/me",
            None,
            third_login["access_token"].as_str()
        )
        .await?
        .0 == StatusCode::UNAUTHORIZED
    );
    ensure!(post(&app, "/api/v1/auth/login", credentials).await?.0 == StatusCode::UNAUTHORIZED);

    let admin = state
        .create_admin("Operator".into(), PASSWORD.into())
        .await?;
    ensure!(admin.username == "operator" && admin.role == "admin");
    ensure!(
        state
            .create_admin("alice".into(), PASSWORD.into())
            .await
            .is_err(),
        "bootstrap promoted an existing user"
    );
    let (_, admin_login) = post(
        &app,
        "/api/v1/auth/login",
        json!({"username":"operator", "password":PASSWORD}),
    )
    .await?;
    ensure!(admin_login["user"]["role"] == "admin");

    let run_admin = || -> Result<std::process::Output> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_aidesk-server"))
            .env("DATABASE_URL", database_url)
            .args([
                "create-admin",
                "--username",
                "cli_operator",
                "--password-stdin",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("missing CLI stdin")?
            .write_all(format!("{PASSWORD}\n").as_bytes())?;
        Ok(child.wait_with_output()?)
    };
    let output = run_admin()?;
    ensure!(
        output.status.success(),
        "administrator CLI failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    ensure!(String::from_utf8_lossy(&output.stdout).contains("Created administrator cli_operator"));
    ensure!(!String::from_utf8_lossy(&output.stdout).contains(PASSWORD));
    ensure!(!String::from_utf8_lossy(&output.stderr).contains(PASSWORD));
    ensure!(
        !run_admin()?.status.success(),
        "administrator CLI silently accepted a duplicate"
    );
    let (status, cli_login) = post(
        &app,
        "/api/v1/auth/login",
        json!({"username":"cli_operator", "password":PASSWORD}),
    )
    .await?;
    ensure!(status == StatusCode::OK && cli_login["user"]["role"] == "admin");
    Ok(())
}

#[tokio::test]
#[ignore = "requires AIDESK_TEST_DATABASE_URL with CREATE/DROP DATABASE permissions"]
async fn mysql_account_and_session_flow() -> Result<()> {
    common::with_database(|pool, url| async move { exercise(pool, &url).await }).await
}
