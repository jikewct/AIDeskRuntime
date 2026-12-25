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

const PASSWORD: &str = "device-integration-password";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

async fn account(app: &Router, name: &str) -> Result<(String, u64)> {
    let credentials = json!({"username": name, "password": PASSWORD});
    ensure!(
        post(app, "/api/v1/auth/register", credentials.clone())
            .await?
            .0
            == StatusCode::CREATED
    );
    let (status, login) = post(app, "/api/v1/auth/login", credentials).await?;
    ensure!(status == StatusCode::OK);
    Ok((
        login["access_token"]
            .as_str()
            .context("missing account token")?
            .into(),
        login["user"]["id"]
            .as_str()
            .context("missing account id")?
            .parse()?,
    ))
}

async fn challenge(app: &Router, token: &str, key: &SecretKey) -> Result<Value> {
    let (status, challenge) = request(
        app,
        Method::POST,
        "/api/v1/devices/challenges",
        Some(json!({"endpoint_id": hex(key.public().as_bytes()).to_uppercase()})),
        Some(token),
    )
    .await?;
    ensure!(
        status == StatusCode::CREATED,
        "challenge failed: {challenge}"
    );
    ensure!(challenge["expires_in"] == 300);
    Ok(challenge)
}

fn signed(challenge: &Value, key: &SecretKey) -> Result<Value> {
    let message = challenge["message"]
        .as_str()
        .context("missing signing message")?;
    Ok(json!({
        "challenge_id": challenge["challenge_id"],
        "signature": hex(&key.sign(message.as_bytes()).to_bytes()),
        "name": "工作电脑", "platform": "macos", "runtime_version": "0.1.0"
    }))
}

async fn register(app: &Router, token: &str, body: Value) -> Result<(StatusCode, Value)> {
    request(
        app,
        Method::POST,
        "/api/v1/devices/register",
        Some(body),
        Some(token),
    )
    .await
}

async fn exercise(pool: MySqlPool, _: String) -> Result<()> {
    migrate(&pool).await?;
    let app = router(AppState::new(pool.clone(), 3600).await?);
    let (alice, alice_id) = account(&app, "alice").await?;
    let (bob, _) = account(&app, "bob").await?;
    let key = SecretKey::from_bytes(&[1; 32]);
    let other = SecretKey::from_bytes(&[2; 32]);
    ensure!(
        request(&app, Method::GET, "/api/v1/devices", None, None)
            .await?
            .0
            == StatusCode::UNAUTHORIZED
    );
    ensure!(
        request(
            &app,
            Method::POST,
            "/api/v1/devices/challenges",
            Some(json!({"endpoint_id":"bad"})),
            Some(&alice)
        )
        .await?
        .0 == StatusCode::BAD_REQUEST
    );

    let first = challenge(&app, &alice, &key).await?;
    let proof = signed(&first, &key)?;
    ensure!(
        request(
            &app,
            Method::POST,
            "/api/v1/devices/register",
            Some(proof.clone()),
            None
        )
        .await?
        .0 == StatusCode::UNAUTHORIZED
    );
    ensure!(
        register(&app, &bob, proof.clone()).await?.0 == StatusCode::BAD_REQUEST,
        "challenge crossed account boundary"
    );
    ensure!(
        register(&app, &alice, signed(&first, &other)?).await?.0 == StatusCode::FORBIDDEN,
        "wrong private key was accepted"
    );
    let (status, device) = register(&app, &alice, proof.clone()).await?;
    ensure!(status == StatusCode::OK, "registration failed: {device}");
    let device_code = device["device_code"]
        .as_str()
        .context("missing device code")?
        .to_owned();
    let device_id = device["id"]
        .as_str()
        .context("missing device id")?
        .to_owned();
    ensure!(device_code.len() == 10 && device_code.bytes().all(|b| b.is_ascii_digit()));
    ensure!(device["endpoint_id"] == hex(key.public().as_bytes()));
    ensure!(device["name"] == "工作电脑");
    ensure!(
        register(&app, &alice, proof).await?.0 == StatusCode::BAD_REQUEST,
        "used challenge was replayed"
    );

    let path = format!("/api/v1/devices/{device_code}");
    let binding_path = format!("{path}/binding");
    ensure!(
        request(&app, Method::GET, &path, None, Some(&alice))
            .await?
            .1
            == device
    );
    for (method, path, body) in [
        (Method::GET, path.clone(), None),
        (Method::PATCH, path.clone(), Some(json!({"name":"stolen"}))),
        (Method::DELETE, binding_path.clone(), None),
    ] {
        ensure!(
            request(&app, method, &path, body, Some(&bob)).await?.0 == StatusCode::NOT_FOUND,
            "another account accessed the device"
        );
    }
    ensure!(
        request(&app, Method::GET, "/api/v1/devices", None, Some(&bob))
            .await?
            .1["devices"]
            == json!([])
    );

    let foreign = challenge(&app, &bob, &key).await?;
    let conflict = register(&app, &bob, signed(&foreign, &key)?).await?;
    ensure!(
        conflict.0 == StatusCode::CONFLICT && conflict.1["error"]["code"] == "device_already_bound"
    );
    ensure!(
        request(&app, Method::GET, &path, None, Some(&alice))
            .await?
            .1
            == device,
        "ownership conflict modified metadata"
    );

    // Two distinct challenges for the same identity must retain a single record.
    let a = signed(&challenge(&app, &alice, &key).await?, &key)?;
    let b = signed(&challenge(&app, &alice, &key).await?, &key)?;
    let (a, b) = tokio::join!(register(&app, &alice, a), register(&app, &alice, b));
    for result in [a?, b?] {
        ensure!(
            result.0 == StatusCode::OK,
            "concurrent re-registration failed: {}",
            result.1
        );
        ensure!(result.1["id"] == device_id && result.1["device_code"] == device_code);
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM devices WHERE endpoint_id = ?")
        .bind(key.public().as_bytes().as_slice())
        .fetch_one(&pool)
        .await?;
    ensure!(count == 1);

    // The same challenge can be successfully consumed only once.
    let one_time = signed(&challenge(&app, &alice, &other).await?, &other)?;
    let (a, b) = tokio::join!(
        register(&app, &alice, one_time.clone()),
        register(&app, &alice, one_time)
    );
    let statuses = [a?.0, b?.0];
    ensure!(statuses.contains(&StatusCode::OK) && statuses.contains(&StatusCode::BAD_REQUEST));

    let expired = challenge(&app, &alice, &SecretKey::from_bytes(&[3; 32])).await?;
    sqlx::query("UPDATE device_challenges SET expires_at = TIMESTAMPADD(SECOND, -1, UTC_TIMESTAMP(6)) WHERE id = UNHEX(?)")
        .bind(expired["challenge_id"].as_str().context("missing challenge id")?).execute(&pool).await?;
    ensure!(
        register(
            &app,
            &alice,
            signed(&expired, &SecretKey::from_bytes(&[3; 32]))?
        )
        .await?
        .0 == StatusCode::BAD_REQUEST
    );

    // Two different accounts race for a new identity. Exactly one may own it.
    let contested = SecretKey::from_bytes(&[4; 32]);
    let a = signed(&challenge(&app, &alice, &contested).await?, &contested)?;
    let b = signed(&challenge(&app, &bob, &contested).await?, &contested)?;
    let (a, b) = tokio::join!(register(&app, &alice, a), register(&app, &bob, b));
    let a = a?;
    let b = b?;
    ensure!(
        [a.0, b.0].contains(&StatusCode::OK) && [a.0, b.0].contains(&StatusCode::CONFLICT),
        "ownership race failed: {a:?} {b:?}"
    );

    let (status, renamed) = request(
        &app,
        Method::PATCH,
        &path,
        Some(json!({"name":"新名称"})),
        Some(&alice),
    )
    .await?;
    ensure!(
        status == StatusCode::OK
            && renamed["name"] == "新名称"
            && renamed["endpoint_id"] == device["endpoint_id"]
    );
    ensure!(
        request(
            &app,
            Method::PATCH,
            &path,
            Some(json!({"name":"x", "endpoint_id":"changed"})),
            Some(&alice)
        )
        .await?
        .0 == StatusCode::BAD_REQUEST
    );
    ensure!(
        request(
            &app,
            Method::GET,
            "/api/v1/devices?limit=0",
            None,
            Some(&alice)
        )
        .await?
        .0 == StatusCode::BAD_REQUEST
    );

    let malformed_page = request(
        &app,
        Method::GET,
        "/api/v1/devices?limit=abc",
        None,
        Some(&alice),
    )
    .await?;
    ensure!(
        malformed_page.0 == StatusCode::BAD_REQUEST
            && malformed_page.1["error"]["code"] == "invalid_request"
    );
    let mut seen = Vec::new();
    let mut after = String::new();
    loop {
        let (status, page) = request(
            &app,
            Method::GET,
            &format!("/api/v1/devices?limit=1{after}"),
            None,
            Some(&alice),
        )
        .await?;
        ensure!(status == StatusCode::OK);
        for row in page["devices"].as_array().context("missing devices")? {
            let id = row["id"]
                .as_str()
                .context("missing paginated id")?
                .to_owned();
            ensure!(!seen.contains(&id), "pagination returned a duplicate");
            seen.push(id);
        }
        match page["next_cursor"].as_str() {
            Some(cursor) => after = format!("&after_id={cursor}"),
            None => break,
        }
        ensure!(seen.len() <= 4, "pagination did not terminate");
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_devices WHERE user_id = ?")
        .bind(alice_id)
        .fetch_one(&pool)
        .await?;
    ensure!(seen.len() == count as usize && seen.contains(&device_id));

    ensure!(
        request(&app, Method::DELETE, &binding_path, None, Some(&alice))
            .await?
            .0
            == StatusCode::NO_CONTENT
    );
    ensure!(
        request(&app, Method::GET, &path, None, Some(&alice))
            .await?
            .0
            == StatusCode::NOT_FOUND
    );
    let transfer = challenge(&app, &bob, &key).await?;
    let (status, rebound) = register(&app, &bob, signed(&transfer, &key)?).await?;
    ensure!(
        status == StatusCode::OK
            && rebound["device_code"] == device_code
            && rebound["id"] == device_id,
        "unbind recycled device identity"
    );
    ensure!(
        request(&app, Method::GET, &path, None, Some(&alice))
            .await?
            .0
            == StatusCode::NOT_FOUND
    );

    sqlx::query("UPDATE users SET status = 'disabled' WHERE id = ?")
        .bind(alice_id)
        .execute(&pool)
        .await?;
    ensure!(
        request(&app, Method::GET, "/api/v1/devices", None, Some(&alice))
            .await?
            .0
            == StatusCode::UNAUTHORIZED
    );
    ensure!(
        request(&app, Method::POST, "/api/v1/auth/logout", None, Some(&bob))
            .await?
            .0
            == StatusCode::NO_CONTENT
    );
    ensure!(
        request(&app, Method::GET, &path, None, Some(&bob)).await?.0 == StatusCode::UNAUTHORIZED
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires AIDESK_TEST_DATABASE_URL with CREATE/DROP DATABASE permissions"]
async fn mysql_device_registration_and_ownership_flow() -> Result<()> {
    common::with_database(exercise).await
}
