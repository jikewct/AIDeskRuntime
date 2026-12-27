//! Two real Host binaries against a disposable local account server.
use super::pair;
use aidesk_runtime::RuntimeClient;
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    time::Duration,
};
use tokio::time::{sleep, timeout};

struct Process(Child);
impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Process {
    async fn start(server: &str, dir: &Path) -> Result<(Self, RuntimeClient)> {
        fs::create_dir_all(dir)?;
        fs::write(dir.join("settings.txt"), "public_relays=0\nlan_visible=0\n")?;
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"));
        cmd.args(["--no-proxy", "--server", server, "--data-dir"])
            .arg(dir)
            .arg("host");
        let mut process = Self(cmd.spawn()?);
        let client = timeout(Duration::from_secs(15), async {
            loop {
                ensure!(
                    process.0.try_wait()?.is_none(),
                    "Host exited during startup"
                );
                if let Ok(client) = RuntimeClient::connect(Some(dir)).await {
                    return Ok::<_, anyhow::Error>(client);
                }
                sleep(Duration::from_millis(100)).await;
            }
        })
        .await??;
        Ok((process, client))
    }

    async fn stop(mut self, client: RuntimeClient) -> Result<()> {
        client.request_stop().await?;
        timeout(Duration::from_secs(10), async {
            while self.0.try_wait()?.is_none() {
                sleep(Duration::from_millis(50)).await;
            }
            ensure!(self.0.wait()?.success());
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }
}

fn session_file(dir: &Path) -> Result<PathBuf> {
    let files = fs::read_dir(dir.join("sessions"))?.collect::<std::io::Result<Vec<_>>>()?;
    ensure!(files.len() == 1);
    Ok(files[0].path())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires AIDESK_TEST_SERVER_URL with a disposable local database"]
async fn two_hosts_isolate_file_sessions() -> Result<()> {
    let server = std::env::var("AIDESK_TEST_SERVER_URL")?;
    ensure!(
        server
            .strip_prefix("http://127.0.0.1:")
            .and_then(|s| s.parse::<u16>().ok())
            .is_some()
    );
    let root = tempfile::tempdir()?;
    let a = root.path().join("controller A");
    let b = root.path().join("target B");
    let (pa, ca) = Process::start(&server, &a).await?;
    let (pb, cb) = Process::start(&server, &b).await?;
    ensure!(ca.identity().endpoint_id != cb.identity().endpoint_id);
    let random = getrandom::u64()?;
    let alice = format!("alice{random:x}");
    let bob = format!("bob{random:x}");
    let password = format!("Test-{:016x}", getrandom::u64()?);
    ca.register(&alice, &password).await?;
    cb.register(&bob, &password).await?;
    ensure!(!ca.restore().await?.authenticated && !cb.restore().await?.authenticated);
    ensure!(ca.login(&alice, &password).await?.device_bound);
    ensure!(!cb.restore().await?.authenticated);
    ensure!(cb.login(&bob, &password).await?.device_bound);
    ensure!(ca.me().await?.username == alice && cb.me().await?.username == bob);
    let fa = session_file(&a)?;
    let fb = session_file(&b)?;
    ensure!(fa.file_name() == fb.file_name());
    ensure!(!fs::read_to_string(&fa)?.contains(&password));
    let endpoint = ca.identity().endpoint_id.clone();
    pa.stop(ca).await?;
    let (pa, ca) = Process::start(&server, &a).await?;
    ensure!(ca.identity().endpoint_id == endpoint && ca.me().await?.username == alice);
    ensure!(cb.me().await?.username == bob);
    let code = cb.get_device_code().await?;
    ensure!(ca.device(&code).await.is_err());
    cb.unbind_device(&code).await?;
    cb.logout().await?;
    ensure!(!fb.exists() && ca.me().await?.username == alice);
    ensure!(cb.login(&alice, &password).await?.device_bound);
    let token = |p: &Path| -> Result<String> {
        let session: serde_json::Value = serde_json::from_slice(&fs::read(p)?)?;
        Ok(session["access_token"]
            .as_str()
            .context("missing token")?
            .to_owned())
    };
    ensure!(token(&fa)? != token(&fb)?);
    // Neither Host has explicit grants. Pairing supplies a route only.
    cb.list_devices().await?;
    pair(ca.identity(), cb.identity()).await?;
    let remote = ca.projects(Some(&code));
    let project = remote.open(root.path().to_str().unwrap()).await?;
    let session = remote.create_session(&project.id, None).await?;
    let client = ca.ai(Some(&code));
    let ai = client.session(&project.id, &session.id);
    ensure!(ai.events(0, 0).await?.events.is_empty());
    let result = timeout(
        Duration::from_secs(20),
        ca.remote()
            .exec(&code, "echo session-ok", Default::default()),
    )
    .await??;
    ensure!(result.exit_code == 0 && result.stdout.trim() == "session-ok");
    // The target remains bound in the directory, but logout revokes its grants.
    cb.logout().await?;
    for error in [
        remote.list().await.unwrap_err(),
        ai.status().await.unwrap_err(),
    ] {
        ensure!(error.downcast::<aidesk_runtime::RemoteError>()?.code == "forbidden");
    }
    ensure!(cb.login(&alice, &password).await?.device_bound);
    cb.list_devices().await?;
    ensure!(remote.get(&project.id).await? == project);
    let revoked = fs::read(&fa)?;
    ca.logout().await?;
    ensure!(!fa.exists() && fb.exists() && cb.me().await?.username == alice);
    // Replay the now revoked session from the local test server to exercise HTTP 401.
    let store = aidesk_device::FileSessionStore::new(&a);
    use aidesk_device::SessionStore;
    store.save(ca.server_origin(), &serde_json::from_slice(&revoked)?)?;
    ensure!(!ca.restore().await?.authenticated && !fa.exists());
    let mut expired: serde_json::Value = serde_json::from_slice(&revoked)?;
    expired["expires_at"] = 0.into();
    store.save(ca.server_origin(), &serde_json::from_value(expired)?)?;
    ensure!(!ca.restore().await?.authenticated && !fa.exists());
    store.save(ca.server_origin(), &serde_json::from_slice(&revoked)?)?;
    fs::write(&fa, b"broken json")?;
    let error = ca
        .restore()
        .await
        .err()
        .context("accepted corrupt session")?;
    ensure!(
        error
            .downcast_ref::<aidesk_runtime::RemoteError>()
            .unwrap()
            .code
            == "credential_store_error"
    );
    ensure!(fa.exists() && ca.status().await?.user.is_none());
    ca.logout().await?;
    ensure!(!fa.exists() && cb.me().await?.username == alice);
    cb.logout().await?;
    ensure!(!fb.exists());
    pa.stop(ca).await?;
    pb.stop(cb).await?;
    Ok(())
}
