mod common;
use aidesk_runtime::{Host, RemoteError, RuntimeClient};
use anyhow::Result;
use std::fs;

fn code(err: anyhow::Error) -> String {
    err.downcast::<RemoteError>().unwrap().code
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_import_is_atomic_and_runs_once() -> Result<()> {
    let data = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    let path = fs::canonicalize(root.path())?;
    let file = data.path().join("projects.json");
    let mut legacy = serde_json::json!({
        "schema_version":1,
        "projects":[{"item":{"id":"p","name":"legacy","path":path,"last_opened_at":42},"hidden":true}],
        "sessions":[
            {"item":{"id":"s","project_id":"p","title":"original","updated_at":42},"hidden":false,"provider":"example","resume_id":"r1"},
            {"item":{"id":"s2","project_id":"missing","title":"removed","updated_at":41},"hidden":true}
        ]
    });
    fs::write(&file, legacy.to_string())?;
    let host = Host::start(common::service(data.path()).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(data.path())).await?;
    let projects = client.projects(None);
    assert_eq!(
        code(projects.list().await.unwrap_err()),
        "project_store_error"
    );
    legacy["sessions"][1]["item"]["project_id"] = serde_json::json!("p");
    fs::write(&file, legacy.to_string())?;
    assert!(projects.list().await?.is_empty());
    let p = projects.open(root.path().to_str().unwrap()).await?;
    assert_eq!(p.id, "p");
    assert_eq!(p.name, "legacy");
    assert_eq!(projects.list_sessions("p").await?.len(), 1);
    projects.rename_session("p", "s", "changed").await?;
    host.stop().await;
    assert_eq!(fs::read_to_string(&file)?, legacy.to_string());
    assert!(!root.path().join(".ai").exists());
    let db = rusqlite::Connection::open(data.path().join("projects.db"))?;
    let resume: String = db.query_row(
        "SELECT resume_id FROM ai_sessions WHERE id='s' AND provider='example'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(resume, "r1");
    // Reopen a v1 database with an existing bound session.
    db.execute_batch(
        "ALTER TABLE ai_sessions DROP COLUMN model;
        ALTER TABLE ai_sessions DROP COLUMN reasoning_effort;
        PRAGMA user_version=1;",
    )?;
    drop(db);
    let host = Host::start(common::service(data.path()).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(data.path())).await?;
    let migrated = client.projects(None).get_session("p", "s").await?;
    assert_eq!(migrated.title, "changed");
    assert_eq!(migrated.model, None);
    assert_eq!(migrated.reasoning_effort, None);
    let db = rusqlite::Connection::open(data.path().join("projects.db"))?;
    assert_eq!(
        db.query_row(
            "SELECT resume_id FROM ai_sessions WHERE id='s' AND provider='example'",
            [],
            |r| r.get::<_, String>(0)
        )?,
        "r1"
    );
    host.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transcript_creation_failure_rolls_back_metadata() -> Result<()> {
    let data = tempfile::tempdir()?;
    let root = tempfile::tempdir()?;
    fs::write(root.path().join(".ai"), "existing file")?;
    let host = Host::start(common::service(data.path()).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(data.path())).await?;
    let projects = client.projects(None);
    let p = projects.open(root.path().to_str().unwrap()).await?;
    assert_eq!(
        code(projects.create_session(&p.id, None).await.unwrap_err()),
        "path_unavailable"
    );
    assert!(projects.list_sessions(&p.id).await?.is_empty());
    assert_eq!(
        fs::read_to_string(root.path().join(".ai"))?,
        "existing file"
    );
    host.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_cli_uses_running_host() -> Result<()> {
    let data = tempfile::tempdir()?;
    let host = Host::start(common::service(data.path()).await?, &[]).await?;
    let cli = |args: &[&str]| -> Result<serde_json::Value> {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
            .arg("--data-dir")
            .arg(data.path())
            .arg("project")
            .args(args)
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(serde_json::from_slice(&out.stdout)?)
    };
    let project = cli(&["open", data.path().to_str().unwrap()])?;
    let p = project["id"].as_str().unwrap();
    cli(&["rename", p, "demo"])?;
    assert_eq!(cli(&["get", p])?["name"], "demo");
    let session = cli(&["session", "create", p, "--title", "smoke"])?;
    let s = session["id"].as_str().unwrap();
    cli(&["session", "rename", p, s, "reviewed"])?;
    assert_eq!(cli(&["session", "get", p, s])?["title"], "reviewed");
    assert_eq!(cli(&["session", "list", p])?[0]["id"], s);
    cli(&["session", "remove", p, s])?;
    cli(&["remove", p])?;
    assert_eq!(cli(&["list"])?, serde_json::json!([]));
    host.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn projects_and_sessions_survive_restart() -> Result<()> {
    let data = tempfile::tempdir()?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().to_str().unwrap();
    let host = Host::start(common::service(data.path()).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(data.path())).await?;
    let projects = client.projects(None);
    assert!(
        client
            .info()
            .await?
            .methods
            .iter()
            .any(|m| m == "project.session.create")
    );
    assert_eq!(
        code(projects.open(".").await.unwrap_err()),
        "invalid_params"
    );
    assert_eq!(
        code(client.projects(Some("")).list().await.unwrap_err()),
        "invalid_params"
    );
    let alias = dir.path().join(".");
    let (p, q) = tokio::try_join!(projects.open(path), projects.open(alias.to_str().unwrap()))?;
    assert_eq!(p.id, q.id);
    assert!(!dir.path().join(".ai").exists());
    assert!(!data.path().join("projects.json").exists());
    assert_eq!(projects.list().await?.len(), 1);
    projects.rename(&p.id, "demo").await?;
    let other = projects.open(data.path().to_str().unwrap()).await?;
    let s = projects.create_session(&p.id, None).await?;
    let transcript = dir.path().join(format!(".ai/sessions/{}.jsonl", s.id));
    assert_eq!(fs::metadata(&transcript)?.len(), 0);
    let message = r#"{"role":"user","content":"private-test-message"}"#;
    fs::write(&transcript, message)?;
    assert_eq!(s.title, "新会话");
    let t = projects.create_session(&p.id, Some("review")).await?;
    assert_eq!(projects.list_sessions(&p.id).await?[0], t);
    assert_eq!(
        code(projects.get_session(&other.id, &s.id).await.unwrap_err()),
        "not_found"
    );
    projects.rename_session(&p.id, &s.id, "design").await?;
    projects.remove_session(&p.id, &t.id).await?;
    assert!(
        dir.path()
            .join(format!(".ai/sessions/{}.jsonl", t.id))
            .is_file()
    );
    projects.remove(&p.id).await?;
    assert_eq!(code(projects.get(&p.id).await.unwrap_err()), "not_found");
    assert!(dir.path().is_dir());
    host.stop().await;
    let host = Host::start(common::service(data.path()).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(data.path())).await?;
    let projects = client.projects(None);
    let restored = projects.open(path).await?;
    assert_eq!(restored.id, p.id);
    assert_eq!(restored.name, "demo");
    assert_eq!(projects.list_sessions(&p.id).await?.len(), 1);
    assert_eq!(projects.get_session(&p.id, &s.id).await?.title, "design");
    assert_eq!(fs::read_to_string(&transcript)?, message);
    let db = fs::read(data.path().join("projects.db"))?;
    assert!(db.starts_with(b"SQLite format 3\0"));
    assert!(!String::from_utf8_lossy(&db).contains("private-test-message"));
    dir.close()?;
    assert_eq!(
        code(projects.create_session(&p.id, None).await.unwrap_err()),
        "path_unavailable"
    );
    assert_eq!(projects.get(&p.id).await?, restored);
    host.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn corrupted_index_is_not_overwritten() -> Result<()> {
    let data = tempfile::tempdir()?;
    let file = data.path().join("projects.json");
    fs::write(&file, "broken")?;
    let host = Host::start(common::service(data.path()).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(data.path())).await?;
    assert_eq!(
        code(
            client
                .projects(None)
                .open(data.path().to_str().unwrap())
                .await
                .unwrap_err()
        ),
        "project_store_error"
    );
    assert_eq!(fs::read_to_string(file)?, "broken");
    client.status().await?;
    host.stop().await;
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn project_index_accepts_linked_parent_but_rejects_linked_database() -> Result<()> {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir()?;
    let data = root.path().join("data");
    let alias = root.path().join("alias");
    fs::create_dir(&data)?;
    symlink(&data, &alias)?;
    let host = Host::start(common::service(&alias).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(&alias)).await?;
    assert!(client.projects(None).list().await?.is_empty());
    host.stop().await;
    let db = data.join("projects.db");
    let saved = data.join("saved.db");
    fs::rename(&db, &saved)?;
    symlink(&saved, &db)?;
    let host = Host::start(common::service(&alias).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(&alias)).await?;
    assert_eq!(
        code(client.projects(None).list().await.unwrap_err()),
        "project_store_error"
    );
    host.stop().await;
    Ok(())
}
