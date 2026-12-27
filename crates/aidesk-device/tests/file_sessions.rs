use aidesk_device::{FileSessionStore, Session, SessionStore, StorageError};
use anyhow::Result;
use std::fs;

fn session(token: &str) -> Session {
    serde_json::from_value(serde_json::json!({
        "user":{"id":"1","username":"alice","role":"user","status":"active","created_at":"now"},
        "access_token":token.repeat(64), "expires_at":2000000000
    }))
    .unwrap()
}

#[test]
fn file_sessions_are_scoped_and_replaceable() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("sessions");
    let store = FileSessionStore::new(tmp.path());
    let a = "https://example.test";
    let b = "http://example.test:8080";
    assert!(store.load(a)?.is_none());
    store.clear(a)?;
    assert!(!dir.exists());
    store.save(a, &session("a"))?;
    assert!(store.load(b)?.is_none());
    store.save(b, &session("b"))?;
    store.save(a, &session("c"))?;
    assert_eq!(fs::read_dir(&dir)?.count(), 2);
    let reopened = FileSessionStore::new(tmp.path());
    for (origin, token) in [(a, "c"), (b, "b")] {
        let stored = reopened.load(origin)?.unwrap();
        assert!(serde_json::to_value(stored)?["access_token"] == token.repeat(64));
    }
    reopened.clear(a)?;
    assert!(store.load(a)?.is_none() && store.load(b)?.is_some());
    let file = fs::read_dir(&dir)?.next().unwrap()?.path();
    assert_eq!(file.file_stem().unwrap().len(), 64);
    assert_eq!(file.extension().unwrap(), "json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&file)?.permissions().mode() & 0o777, 0o600);
    }
    fs::write(&file, b"{")?;
    assert!(matches!(store.load(b), Err(StorageError::InvalidData)));
    store.clear(b)?;
    store.clear(b)?;
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_linked_sessions_and_public_files() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir()?;
    let dir = tmp.path().join("sessions");
    let other = tempfile::tempdir()?;
    let store = FileSessionStore::new(tmp.path());
    symlink(other.path(), &dir)?;
    assert!(store.save("a", &session("a")).is_err());
    assert!(store.load("a").is_err());
    fs::remove_file(&dir)?;
    store.save("a", &session("a"))?;
    let file = fs::read_dir(&dir)?.next().unwrap()?.path();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644))?;
    assert!(store.load("a").is_err());
    fs::remove_file(&file)?;
    let target = other.path().join("untouched");
    fs::write(&target, b"keep")?;
    symlink(&target, &file)?;
    assert!(store.load("a").is_err());
    assert!(store.save("a", &session("a")).is_err());
    assert!(store.clear("a").is_err());
    assert_eq!(fs::read(target)?, b"keep");
    Ok(())
}
