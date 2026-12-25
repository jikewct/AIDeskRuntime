use aidesk_server::{AppState, router};
use anyhow::{Result, ensure};
use axum::{
    body::{Body, to_bytes},
    http::{Request, StatusCode},
};
use sqlx::mysql::MySqlPoolOptions;
use tower::ServiceExt;

#[tokio::test]
async fn admin_assets_are_self_contained_and_queries_require_authentication() -> Result<()> {
    // No database connection: public assets and missing-auth rejection need none.
    let pool = MySqlPoolOptions::new().connect_lazy("mysql://unused:unused@127.0.0.1/unused")?;
    let app = router(AppState::new(pool, 3600).await?);
    let redirect = app
        .clone()
        .oneshot(Request::builder().uri("/admin").body(Body::empty())?)
        .await?;
    ensure!(
        redirect.status() == StatusCode::PERMANENT_REDIRECT
            && redirect.headers()["location"] == "/admin/"
    );
    for (path, content_type) in [
        ("/admin/", "text/html"),
        ("/admin/app.js", "text/javascript"),
        ("/admin/style.css", "text/css"),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty())?)
            .await?;
        ensure!(response.status() == StatusCode::OK);
        let headers = response.headers();
        ensure!(headers["content-type"].to_str()?.starts_with(content_type));
        ensure!(
            headers["cache-control"] == "no-store"
                && headers["x-content-type-options"] == "nosniff"
        );
        ensure!(
            headers["content-security-policy"]
                .to_str()?
                .contains("frame-ancestors 'none'")
        );
        let bytes = to_bytes(response.into_body(), 65536).await?;
        ensure!(!bytes.is_empty());
    }
    for path in ["/api/v1/admin/users", "/api/v1/admin/devices"] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty())?)
            .await?;
        ensure!(response.status() == StatusCode::UNAUTHORIZED);
    }
    Ok(())
}
