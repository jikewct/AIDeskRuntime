mod common;

use aidesk_server::{AppState, migrate, router};
use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    http::{Method, StatusCode},
};
use common::{post, request};
use iroh_base::SecretKey;
use serde_json::{Value, json};
use sqlx::MySqlPool;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn proof(challenge: &Value, key: &SecretKey) -> Result<Value> {
    Ok(json!({"challenge_id": challenge["challenge_id"],
        "signature": hex(&key.sign(challenge["message"].as_str().context("missing message")?.as_bytes()).to_bytes())}))
}

async fn registration(app: &Router, key: &SecretKey) -> Result<Value> {
    let (status, challenge) = post(
        app,
        "/api/v1/devices/challenges",
        json!({"endpoint_id":hex(key.public().as_bytes())}),
    )
    .await?;
    ensure!(status == StatusCode::CREATED);
    ensure!(
        challenge["message"]
            .as_str()
            .context("missing message")?
            .starts_with("aidesk/device-registration/v2\n")
    );
    Ok(challenge)
}

fn metadata(mut proof: Value) -> Value {
    proof["name"] = json!("Guest device");
    proof["platform"] = json!("linux");
    proof["runtime_version"] = json!("0.1.0");
    proof
}

async fn exercise(pool: MySqlPool, _: String) -> Result<()> {
    migrate(&pool).await?;
    let app = router(AppState::new(pool.clone(), 3600).await?);
    let key = SecretKey::from_bytes(&[31; 32]);
    let wrong = SecretKey::from_bytes(&[32; 32]);
    let challenge = registration(&app, &key).await?;
    // Issuing a challenge cannot claim an identity or a code.
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices")
        .fetch_one(&pool)
        .await?;
    ensure!(count == 0);
    ensure!(
        post(
            &app,
            "/api/v1/devices/register",
            metadata(proof(&challenge, &wrong)?)
        )
        .await?
        .0 == StatusCode::FORBIDDEN
    );
    let body = metadata(proof(&challenge, &key)?);
    let (status, device) = post(&app, "/api/v1/devices/register", body.clone()).await?;
    ensure!(status == StatusCode::OK && device["bound_at"].is_null());
    let code = device["device_code"].as_str().context("missing code")?;
    ensure!(code.len() == 10 && code.bytes().all(|b| b.is_ascii_digit()));
    ensure!(post(&app, "/api/v1/devices/register", body).await?.0 == StatusCode::BAD_REQUEST);
    let bindings: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_devices")
        .fetch_one(&pool)
        .await?;
    ensure!(bindings == 0);
    // Re-enrollment keeps the same code, including after a server restart.
    let restarted = router(AppState::new(pool.clone(), 3600).await?);
    let again = registration(&restarted, &key).await?;
    let (_, repeated) = post(
        &restarted,
        "/api/v1/devices/register",
        metadata(proof(&again, &key)?),
    )
    .await?;
    ensure!(repeated["device_code"] == code && repeated["id"] == device["id"]);
    let heartbeat_path = format!("/api/v1/devices/{code}/heartbeat");
    let challenge_path = format!("{heartbeat_path}/challenges");
    let (status, heartbeat) = request(&app, Method::POST, &challenge_path, None, None).await?;
    ensure!(status == StatusCode::CREATED);
    ensure!(
        post(&app, &heartbeat_path, proof(&heartbeat, &wrong)?)
            .await?
            .0
            == StatusCode::FORBIDDEN
    );
    let signed = proof(&heartbeat, &key)?;
    let (a, b) = tokio::join!(
        post(&app, &heartbeat_path, signed.clone()),
        post(&app, &heartbeat_path, signed)
    );
    let statuses = [a?.0, b?.0];
    ensure!(statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::BAD_REQUEST));
    // Registration proofs cannot be used as heartbeat proofs.
    let other = registration(&app, &key).await?;
    ensure!(post(&app, &heartbeat_path, proof(&other, &key)?).await?.0 == StatusCode::BAD_REQUEST);
    let (_, expired) = request(&app, Method::POST, &challenge_path, None, None).await?;
    sqlx::query("UPDATE device_challenges SET expires_at=TIMESTAMPADD(SECOND,-1,UTC_TIMESTAMP(6)) WHERE id=UNHEX(?)")
        .bind(expired["challenge_id"].as_str()).execute(&pool).await?;
    ensure!(
        post(&app, &heartbeat_path, proof(&expired, &key)?).await?.0 == StatusCode::BAD_REQUEST
    );
    // Possession of another device key cannot report this device's presence.
    let other_key = SecretKey::from_bytes(&[33; 32]);
    let c = registration(&app, &other_key).await?;
    let (_, second) = post(
        &app,
        "/api/v1/devices/register",
        metadata(proof(&c, &other_key)?),
    )
    .await?;
    let (_, c) = request(&app, Method::POST, &challenge_path, None, None).await?;
    let second_path = format!(
        "/api/v1/devices/{}/heartbeat",
        second["device_code"].as_str().unwrap()
    );
    ensure!(post(&app, &second_path, proof(&c, &key)?).await?.0 == StatusCode::BAD_REQUEST);
    // An invalid supplied account credential must never downgrade to anonymous.
    ensure!(
        request(
            &app,
            Method::POST,
            "/api/v1/devices/challenges",
            Some(json!({"endpoint_id":hex(key.public().as_bytes())})),
            Some(&"0".repeat(64))
        )
        .await?
        .0 == StatusCode::UNAUTHORIZED
    );

    let credentials = json!({"username":"guestowner","password":"independent-device-test"});
    ensure!(
        post(&app, "/api/v1/auth/register", credentials.clone())
            .await?
            .0
            == StatusCode::CREATED
    );
    let (_, login) = post(&app, "/api/v1/auth/login", credentials).await?;
    let token = login["access_token"].as_str().context("missing token")?;
    // Anonymous registration proofs cannot be upgraded into account bindings.
    ensure!(
        request(
            &app,
            Method::POST,
            "/api/v1/devices/register",
            Some(metadata(proof(&other, &key)?)),
            Some(token)
        )
        .await?
        .0 == StatusCode::BAD_REQUEST
    );
    let (_, account_proof) = request(
        &app,
        Method::POST,
        "/api/v1/devices/challenges",
        Some(json!({"endpoint_id":hex(key.public().as_bytes())})),
        Some(token),
    )
    .await?;
    let (status, bound) = request(
        &app,
        Method::POST,
        "/api/v1/devices/register",
        Some(metadata(proof(&account_proof, &key)?)),
        Some(token),
    )
    .await?;
    ensure!(
        status == StatusCode::OK
            && bound["device_code"] == code
            && bound["online"] == true
            && bound["bound_at"].is_string()
    );
    let (_, c) = request(&app, Method::POST, &challenge_path, None, None).await?;
    ensure!(
        request(&app, Method::POST, "/api/v1/auth/logout", None, Some(token))
            .await?
            .0
            == StatusCode::NO_CONTENT
    );
    // Logging out does not invalidate a device-only heartbeat challenge.
    let (status, guest) = post(&app, &heartbeat_path, proof(&c, &key)?).await?;
    ensure!(status == StatusCode::OK && guest["online"] == true && guest["bound_at"].is_null());
    let credentials = json!({"username":"guestowner","password":"independent-device-test"});
    let (_, login) = post(&app, "/api/v1/auth/login", credentials).await?;
    let token = login["access_token"].as_str().context("missing token")?;
    ensure!(
        request(
            &app,
            Method::DELETE,
            &format!("/api/v1/devices/{code}/binding"),
            None,
            Some(token)
        )
        .await?
        .0 == StatusCode::NO_CONTENT
    );
    let (_, c) = request(&app, Method::POST, &challenge_path, None, None).await?;
    ensure!(post(&app, &heartbeat_path, proof(&c, &key)?).await?.1["online"] == true);
    let (_, list) = request(&app, Method::GET, "/api/v1/devices", None, Some(token)).await?;
    ensure!(list["devices"].as_array().unwrap().is_empty());
    // Device presence expires independently of account sessions.
    sqlx::query("UPDATE devices SET last_seen_at=TIMESTAMPADD(SECOND,-91,UTC_TIMESTAMP(6)) WHERE device_code=?")
        .bind(code).execute(&pool).await?;
    let c = registration(&app, &key).await?;
    let (_, offline) = post(&app, "/api/v1/devices/register", metadata(proof(&c, &key)?)).await?;
    ensure!(offline["online"] == false && offline["device_code"] == code);
    Ok(())
}

#[tokio::test]
#[ignore = "requires AIDESK_TEST_DATABASE_URL with CREATE/DROP DATABASE permissions"]
async fn device_registration_presence_and_binding_are_independent() -> Result<()> {
    common::with_database(exercise).await
}
