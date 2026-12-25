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

const CODE: &str = "0123456789";
const PASSWORD: &str = "heartbeat-test-password";
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn path(suffix: &str) -> String {
    format!("/api/v1/devices/{CODE}/{suffix}")
}
async fn challenge(app: &Router, token: &str) -> Result<Value> {
    let (status, body) = request(
        app,
        Method::POST,
        &path("heartbeat/challenges"),
        None,
        Some(token),
    )
    .await?;
    ensure!(status == StatusCode::CREATED, "challenge failed: {body}");
    Ok(body)
}
fn signed(challenge: &Value, key: &SecretKey) -> Result<Value> {
    Ok(
        json!({"challenge_id":challenge["challenge_id"],"signature":hex(&key.sign(challenge["message"].as_str().context("missing message")?.as_bytes()).to_bytes())}),
    )
}
async fn beat(app: &Router, token: &str, body: Value) -> Result<(StatusCode, Value)> {
    request(
        app,
        Method::POST,
        &path("heartbeat"),
        Some(body),
        Some(token),
    )
    .await
}
async fn detail(app: &Router, token: &str) -> Result<Value> {
    let (status, body) = request(
        app,
        Method::GET,
        &format!("/api/v1/devices/{CODE}"),
        None,
        Some(token),
    )
    .await?;
    ensure!(status == StatusCode::OK);
    Ok(body)
}
async fn exercise(pool: MySqlPool, _: String) -> Result<()> {
    migrate(&pool).await?;
    let state = AppState::new(pool.clone(), 3600).await?;
    let admin = state
        .bootstrap_admin("operator".into(), PASSWORD.into())
        .await?;
    ensure!(
        state
            .bootstrap_admin("operator".into(), PASSWORD.into())
            .await?
            .id
            == admin.id
    );
    ensure!(
        state
            .bootstrap_admin("operator".into(), "different-password".into())
            .await
            .is_err()
    );
    let app = router(state);
    let mut accounts = Vec::new();
    for name in ["alice", "bob"] {
        let credentials = json!({"username":name,"password":PASSWORD});
        let (status, _) = post(&app, "/api/v1/auth/register", credentials.clone()).await?;
        ensure!(status == StatusCode::CREATED);
        let (_, login) = post(&app, "/api/v1/auth/login", credentials).await?;
        accounts.push((
            login["access_token"]
                .as_str()
                .context("missing token")?
                .to_owned(),
            login["user"]["id"]
                .as_str()
                .context("missing id")?
                .parse::<u64>()?,
        ));
    }
    let (alice, alice_id) = &accounts[0];
    let (bob, _) = &accounts[1];
    let key = SecretKey::from_bytes(&[3; 32]);
    let wrong = SecretKey::from_bytes(&[4; 32]);
    let id = sqlx::query("INSERT INTO devices (device_code,endpoint_id,name,platform,runtime_version) VALUES (?,?,'Heartbeat test','linux','0.1.0')").bind(CODE).bind(key.public().as_bytes().as_slice()).execute(&pool).await?.last_insert_id();
    sqlx::query("INSERT INTO user_devices (device_id,user_id) VALUES (?,?)")
        .bind(id)
        .bind(alice_id)
        .execute(&pool)
        .await?;
    let device = detail(&app, alice).await?;
    ensure!(device["online"] == false && device["last_seen_at"].is_null());
    ensure!(request(&app, Method::GET, "/ready", None, None).await?.0 == StatusCode::OK);
    ensure!(
        request(
            &app,
            Method::POST,
            &path("heartbeat/challenges"),
            None,
            None
        )
        .await?
        .0 == StatusCode::UNAUTHORIZED
    );
    ensure!(
        request(
            &app,
            Method::POST,
            &path("heartbeat/challenges"),
            None,
            Some(bob)
        )
        .await?
        .0 == StatusCode::NOT_FOUND
    );
    ensure!(beat(&app, alice, json!({})).await?.0 == StatusCode::BAD_REQUEST);

    let proof = challenge(&app, alice).await?;
    ensure!(proof["expires_in"] == 60);
    ensure!(beat(&app, alice, signed(&proof, &wrong)?).await?.0 == StatusCode::FORBIDDEN);
    let body = signed(&proof, &key)?;
    let (status, device) = beat(&app, alice, body.clone()).await?;
    ensure!(
        status == StatusCode::OK && device["online"] == true && device["last_seen_at"].is_string()
    );
    ensure!(beat(&app, alice, body).await?.0 == StatusCode::BAD_REQUEST);
    // Presence survives server reconstruction because its source is MySQL.
    let restarted = router(AppState::new(pool.clone(), 3600).await?);
    ensure!(detail(&restarted, alice).await?["online"] == true);
    sqlx::query("UPDATE user_devices SET last_seen_at=TIMESTAMPADD(SECOND,-91,UTC_TIMESTAMP(6)) WHERE device_id=?").bind(id).execute(&pool).await?;
    ensure!(detail(&app, alice).await?["online"] == false);

    let expired = challenge(&app, alice).await?;
    sqlx::query("UPDATE device_challenges SET expires_at=TIMESTAMPADD(SECOND,-1,UTC_TIMESTAMP(6)) WHERE id=UNHEX(?)").bind(expired["challenge_id"].as_str()).execute(&pool).await?;
    ensure!(beat(&app, alice, signed(&expired, &key)?).await?.0 == StatusCode::BAD_REQUEST);
    let heartbeat = challenge(&app, alice).await?;
    let mut wrong_purpose = signed(&heartbeat, &key)?;
    wrong_purpose["name"] = json!("Test");
    wrong_purpose["platform"] = json!("linux");
    wrong_purpose["runtime_version"] = json!("0.1.0");
    ensure!(
        request(
            &app,
            Method::POST,
            "/api/v1/devices/register",
            Some(wrong_purpose),
            Some(alice)
        )
        .await?
        .0 == StatusCode::BAD_REQUEST
    );
    let (_, registration) = request(
        &app,
        Method::POST,
        "/api/v1/devices/challenges",
        Some(json!({"endpoint_id":hex(key.public().as_bytes())})),
        Some(alice),
    )
    .await?;
    ensure!(beat(&app, alice, signed(&registration, &key)?).await?.0 == StatusCode::BAD_REQUEST);
    // Concurrent replay: exactly one request may update presence.
    let proof = signed(&challenge(&app, alice).await?, &key)?;
    let (a, b) = tokio::join!(beat(&app, alice, proof.clone()), beat(&app, alice, proof));
    let statuses = [a?.0, b?.0];
    ensure!(statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::BAD_REQUEST));

    let stale = signed(&challenge(&app, alice).await?, &key)?;
    ensure!(
        request(&app, Method::DELETE, &path("binding"), None, Some(alice))
            .await?
            .0
            == StatusCode::NO_CONTENT
    );
    // Rebind to the same account with a real registration proof. Its new binding
    // generation must reject challenges issued before the unbind.
    let (_, registration) = request(
        &app,
        Method::POST,
        "/api/v1/devices/challenges",
        Some(json!({"endpoint_id":hex(key.public().as_bytes())})),
        Some(alice),
    )
    .await?;
    let mut body = signed(&registration, &key)?;
    body["name"] = json!("Test");
    body["platform"] = json!("linux");
    body["runtime_version"] = json!("0.1.0");
    ensure!(
        request(
            &app,
            Method::POST,
            "/api/v1/devices/register",
            Some(body),
            Some(alice)
        )
        .await?
        .0 == StatusCode::OK
    );
    ensure!(detail(&app, alice).await?["online"] == false);
    ensure!(beat(&app, alice, stale).await?.0 == StatusCode::BAD_REQUEST);
    let proof = signed(&challenge(&app, alice).await?, &key)?;
    ensure!(beat(&app, bob, proof.clone()).await?.0 == StatusCode::NOT_FOUND);
    ensure!(beat(&app, alice, proof).await?.0 == StatusCode::OK);
    let (_, observer) = post(
        &app,
        "/api/v1/auth/login",
        json!({"username":"alice","password":PASSWORD}),
    )
    .await?;
    let observer = observer["access_token"]
        .as_str()
        .context("missing observer token")?;
    ensure!(
        request(&app, Method::POST, "/api/v1/auth/logout", None, Some(alice))
            .await?
            .0
            == StatusCode::NO_CONTENT
    );
    ensure!(detail(&app, observer).await?["online"] == false);
    ensure!(
        request(
            &app,
            Method::POST,
            &path("heartbeat/challenges"),
            None,
            Some(alice)
        )
        .await?
        .0 == StatusCode::UNAUTHORIZED
    );
    let proof = signed(&challenge(&app, observer).await?, &key)?;
    ensure!(beat(&app, observer, proof).await?.0 == StatusCode::OK);
    sqlx::query(
        "UPDATE sessions SET expires_at=TIMESTAMPADD(SECOND,-1,UTC_TIMESTAMP(6)) WHERE user_id=?",
    )
    .bind(alice_id)
    .execute(&pool)
    .await?;
    let (_, admin_login) = post(
        &app,
        "/api/v1/admin/login",
        json!({"username":"operator","password":PASSWORD}),
    )
    .await?;
    let admin_token = admin_login["access_token"]
        .as_str()
        .context("missing admin token")?;
    let (status, list) = request(
        &app,
        Method::GET,
        "/api/v1/admin/devices",
        None,
        Some(admin_token),
    )
    .await?;
    ensure!(
        status == StatusCode::OK
            && list["devices"][0]["online"] == false
            && list["devices"][0]["last_seen_at"].is_string()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires AIDESK_TEST_DATABASE_URL with CREATE/DROP DATABASE permissions"]
async fn heartbeat_proofs_presence_expiry_and_binding_lifecycle() -> Result<()> {
    common::with_database(exercise).await
}
