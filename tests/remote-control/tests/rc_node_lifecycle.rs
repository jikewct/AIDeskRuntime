use std::{fs, path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use iroh::SecretKey;
use remote_control::{Node, NodeOptions};
use tokio::time::timeout;

const START_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

struct TestData(PathBuf);

impl TestData {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "aidesk-rc-node-{}-{}",
            std::process::id(),
            SecretKey::generate().public()
        ));
        fs::create_dir(&path).context("create isolated node data directory")?;
        let data = Self(path);
        fs::write(
            data.0.join("settings.txt"),
            "public_relays=0\nlan_visible=0\n",
        )?;
        Ok(data)
    }

    fn options(&self) -> NodeOptions {
        NodeOptions::headless(self.0.join("device.key"))
    }
}

impl Drop for TestData {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

async fn start(data: &TestData) -> Result<Node> {
    timeout(START_TIMEOUT, Node::start(data.options()))
        .await
        .context("node startup timed out")?
        .context("start embedded headless node")
}

async fn stop(node: &Node) -> Result<()> {
    timeout(STOP_TIMEOUT, node.stop())
        .await
        .context("node shutdown timed out")?;
    ensure!(node.is_closed(), "node endpoint remained open after stop");
    Ok(())
}

fn check_ready(node: &Node) -> Result<()> {
    ensure!(!node.is_closed(), "node endpoint is already closed");
    ensure!(
        !node.bound_sockets().is_empty(),
        "node has no bound sockets"
    );
    let version = node.request("version");
    ensure!(
        version.starts_with("ok\n") && version.lines().nth(1).is_some_and(|s| !s.is_empty()),
        "node did not respond to the version request"
    );
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn headless_node_starts_stops_and_restarts_with_the_same_identity() -> Result<()> {
    let data = TestData::new()?;
    let node = start(&data).await?;
    let id = node.id();

    let checks = async {
        check_ready(&node)?;
        let key: [u8; 32] = fs::read(data.0.join("device.key"))?
            .try_into()
            .map_err(|_| anyhow::anyhow!("persisted device key must contain 32 bytes"))?;
        ensure!(
            SecretKey::from_bytes(&key).public() == id,
            "wrong node identity"
        );

        // A second instance must fail at the identity lock without disrupting
        // the first node. Unexpected success is cleaned up before failing.
        match timeout(START_TIMEOUT, Node::start(data.options())).await? {
            Ok(duplicate) => {
                stop(&duplicate).await?;
                bail!("a second node started with the same identity");
            }
            Err(error) => ensure!(
                error.to_string().contains("another remote-control process"),
                "duplicate startup failed for an unexpected reason: {error:#}"
            ),
        }
        check_ready(&node)
    }
    .await;
    let stopped = stop(&node).await;
    checks?;
    stopped?;

    // Keep the old handle alive: stop must release the identity lock itself.
    let restarted = start(&data).await?;
    let checks = check_ready(&restarted).and_then(|()| {
        ensure!(
            restarted.id() == id,
            "restart changed the persisted identity"
        );
        Ok(())
    });
    let stopped = stop(&restarted).await;
    checks?;
    stopped?;
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn headless_node_rejects_an_invalid_key_and_can_retry() -> Result<()> {
    let data = TestData::new()?;
    let key_path = data.0.join("device.key");
    fs::write(&key_path, b"invalid key")?;

    match timeout(START_TIMEOUT, Node::start(data.options())).await? {
        Ok(node) => {
            stop(&node).await?;
            bail!("node accepted an invalid device key");
        }
        Err(error) => ensure!(
            error.to_string().contains("key file must be 32 bytes"),
            "unexpected invalid-key error: {error:#}"
        ),
    }
    ensure!(
        fs::read(&key_path)? == b"invalid key",
        "invalid key was overwritten"
    );

    // Repair only this test's key and prove failed startup left no lock behind.
    fs::write(&key_path, SecretKey::generate().to_bytes())?;
    let node = start(&data).await?;
    let checks = check_ready(&node);
    let stopped = stop(&node).await;
    checks?;
    stopped?;
    Ok(())
}
