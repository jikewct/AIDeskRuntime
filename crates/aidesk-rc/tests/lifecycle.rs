use aidesk_rc::{NodeIdentity, RcService};
use anyhow::{Result, ensure};
use std::{fs, time::Duration};
use tokio::time::timeout;

#[tokio::test]
async fn service_rejects_missing_corrupt_and_mismatched_identity_without_replacing_key()
-> Result<()> {
    let dir = tempfile::tempdir()?;
    let secret = rc_ident::SecretKey::generate();
    let mut identity = NodeIdentity {
        key_path: dir.path().join("device.key"),
        endpoint_id: secret.public().to_string(),
    };
    ensure!(RcService::start(&identity).await.is_err());
    ensure!(!identity.key_path.exists());
    fs::write(&identity.key_path, b"broken")?;
    ensure!(RcService::start(&identity).await.is_err());
    ensure!(fs::read(&identity.key_path)? == b"broken");
    fs::write(&identity.key_path, secret.to_bytes())?;
    identity.endpoint_id = rc_ident::SecretKey::generate().public().to_string();
    ensure!(RcService::start(&identity).await.is_err());
    ensure!(fs::read(&identity.key_path)? == secret.to_bytes());
    Ok(())
}

#[tokio::test]
async fn service_uses_supplied_identity_rejects_duplicates_and_restarts() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("settings.txt"),
        "public_relays=0\nlan_visible=0\n",
    )?;
    let secret = rc_ident::SecretKey::generate();
    let identity = NodeIdentity {
        key_path: dir.path().join("device.key"),
        endpoint_id: secret.public().to_string(),
    };
    fs::write(&identity.key_path, secret.to_bytes())?;
    let key = fs::read(&identity.key_path)?;
    let rc = timeout(Duration::from_secs(15), RcService::start(&identity)).await??;
    let checks = async {
        ensure!(rc.endpoint_id() == identity.endpoint_id && !rc.is_closed());
        ensure!(
            !dir.path().join("node-ipc.json").exists(),
            "RcService must not start Runtime IPC"
        );
        match timeout(Duration::from_secs(15), RcService::start(&identity)).await? {
            Ok(duplicate) => {
                duplicate.stop().await;
                anyhow::bail!("duplicate identity was accepted");
            }
            Err(error) => ensure!(format!("{error:#}").contains("another remote-control process")),
        }
        ensure!(
            !rc.is_closed(),
            "duplicate startup disrupted the first node"
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    timeout(Duration::from_secs(5), rc.stop()).await?;
    checks?;
    ensure!(rc.is_closed());

    let restarted = timeout(Duration::from_secs(15), RcService::start(&identity)).await??;
    let id = restarted.endpoint_id();
    timeout(Duration::from_secs(5), restarted.stop()).await?;
    ensure!(id == identity.endpoint_id && restarted.is_closed());
    ensure!(fs::read(&identity.key_path)? == key);
    Ok(())
}
