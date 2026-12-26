use aidesk_device::{AuthClient, ClientConfig, DeviceIdentity, DeviceService, MemorySessionStore};
use anyhow::{Result, ensure};
use std::{
    fs,
    sync::{Arc, Barrier},
};

fn client(url: &str) -> Result<AuthClient> {
    let mut config = ClientConfig::new(url);
    config.use_proxy_env = false;
    Ok(AuthClient::new(config)?)
}

#[tokio::test]
async fn device_service_initializes_offline_and_reuses_identity_after_logout_and_restart()
-> Result<()> {
    let root = tempfile::tempdir()?;
    let data_dir = root.path().join("runtime");
    let store = Arc::new(MemorySessionStore::default());
    let mut service =
        DeviceService::with_data_dir(client("http://127.0.0.1:9")?, store.clone(), &data_dir);
    ensure!(service.local_device_info().is_none());
    let first = service.prepare_local_identity().await?;
    ensure!(service.current_user().is_none());
    ensure!(first.key_path == data_dir.join("device.key"));
    let original = fs::read(&first.key_path)?;
    ensure!(original.len() == 32);
    let key: [u8; 32] = original.as_slice().try_into()?;
    let public = iroh_base::SecretKey::from_bytes(&key).public();
    let public_hex: String = public
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(first.endpoint_id == public_hex);
    service.logout().await?;
    ensure!(service.prepare_local_identity().await? == first);
    drop(service);
    let mut restarted =
        DeviceService::with_data_dir(client("https://other-server.example")?, store, &data_dir);
    ensure!(restarted.prepare_local_identity().await? == first);
    ensure!(
        fs::read(&first.key_path)? == original,
        "identity changed across logout or server change"
    );
    let mut other = DeviceService::with_data_dir(
        client("http://127.0.0.1:9")?,
        Arc::new(MemorySessionStore::default()),
        root.path().join("other"),
    );
    ensure!(other.prepare_local_identity().await?.endpoint_id != first.endpoint_id);
    Ok(())
}

#[test]
fn concurrent_initializers_publish_one_complete_private_key() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("new-data/device.key");
    let barrier = Arc::new(Barrier::new(8));
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let path = path.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                DeviceIdentity::load_or_create(path).map(|id| id.endpoint_id())
            })
        })
        .collect();
    let expected = workers
        .into_iter()
        .map(|worker| worker.join().expect("identity initializer panicked"))
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(expected.iter().all(|id| id == &expected[0]));
    ensure!(fs::read(&path)?.len() == 32);
    ensure!(DeviceIdentity::load(&path)?.endpoint_id() == expected[0]);
    ensure!(
        fs::read_dir(path.parent().unwrap())?.count() == 1,
        "temporary key files were left behind"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(fs::metadata(&path)?.permissions().mode() & 0o777 == 0o600);
        ensure!(fs::metadata(path.parent().unwrap())?.permissions().mode() & 0o777 == 0o700);
    }
    Ok(())
}

#[test]
fn invalid_existing_keys_are_never_replaced() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("device.key");
    fs::write(&path, b"invalid")?;
    ensure!(DeviceIdentity::load_or_create(&path).is_err());
    ensure!(fs::read(&path)? == b"invalid");
    let directory = root.path().join("directory-key");
    fs::create_dir(&directory)?;
    ensure!(DeviceIdentity::load_or_create(&directory).is_err());
    #[cfg(unix)]
    {
        let missing = root.path().join("missing-target");
        let link = root.path().join("link-key");
        std::os::unix::fs::symlink(&missing, &link)?;
        ensure!(DeviceIdentity::load_or_create(&link).is_err());
        ensure!(
            !missing.exists(),
            "initialization followed a broken symbolic link"
        );
    }
    Ok(())
}

#[test]
fn device_only_proofs_reject_other_accounts_devices_and_purposes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let identity = DeviceIdentity::load_or_create(dir.path().join("device.key"))?;
    let id = "c".repeat(64);
    let endpoint = identity.endpoint_id();
    let registration = format!("aidesk/device-registration/v2\n{id}\n{endpoint}");
    ensure!(
        identity
            .sign_device_challenge(None, &id, &registration)
            .is_ok()
    );
    ensure!(
        identity
            .sign_device_challenge(Some("0123456789"), &id, &registration)
            .is_err()
    );
    let heartbeat = format!("aidesk/device-heartbeat/v2\n{id}\n0123456789\n{endpoint}");
    ensure!(
        identity
            .sign_device_challenge(Some("0123456789"), &id, &heartbeat)
            .is_ok()
    );
    ensure!(
        identity
            .sign_device_challenge(Some("0123456788"), &id, &heartbeat)
            .is_err()
    );
    ensure!(
        identity
            .sign_device_challenge(None, &"d".repeat(64), &registration)
            .is_err()
    );
    let foreign = format!("aidesk/device-registration/v2\n{id}\n{}", "11".repeat(32));
    ensure!(identity.sign_device_challenge(None, &id, &foreign).is_err());
    let account = format!("aidesk/device-registration/v1\n{id}\n1\n{endpoint}");
    ensure!(identity.sign_device_challenge(None, &id, &account).is_err());
    ensure!(
        identity
            .sign_registration_challenge("1", &id, &registration)
            .is_err()
    );
    Ok(())
}
