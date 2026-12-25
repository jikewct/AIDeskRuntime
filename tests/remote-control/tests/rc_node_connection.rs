use std::{fs, io::ErrorKind, path::PathBuf, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use iroh::{EndpointId, SecretKey};
use rc_ident::conn_code::{ConnCode, Find};
use rc_net::net::PathKind;
use remote_control::{Node, NodeOptions};
use tokio::time::{sleep, timeout};

const START_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const OFFLINE_TIMEOUT: Duration = Duration::from_secs(10);

struct TestPairData(PathBuf);

impl TestPairData {
    fn new() -> Result<Self> {
        let path = std::env::temp_dir().join(format!(
            "aidesk-rc-pair-{}-{}",
            std::process::id(),
            SecretKey::generate().public()
        ));
        fs::create_dir(&path)?;
        let data = Self(path);
        for name in ["controller", "host"] {
            let path = data.0.join(name);
            fs::create_dir(&path)?;
            fs::write(
                path.join("settings.txt"),
                format!("name={name}\npublic_relays=0\nlan_visible=0\n"),
            )?;
        }
        Ok(data)
    }

    fn options(&self, name: &str) -> NodeOptions {
        NodeOptions::headless(self.0.join(name).join("device.key"))
    }

    fn ensure_not_saved(&self, name: &str, peer: EndpointId) -> Result<()> {
        let content = match fs::read_to_string(self.0.join(name).join("devices.txt")) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let peer = peer.to_string();
        ensure!(
            !content
                .lines()
                .any(|line| line.split('\t').next() == Some(peer.as_str())),
            "temporary peer was persisted in {name}'s device list"
        );
        Ok(())
    }
}

impl Drop for TestPairData {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ask(node: &Node, command: &str) -> Result<String> {
    let reply = node.request(command);
    // Do not include the command or reply in errors: connection codes carry tokens.
    reply
        .strip_prefix("ok\t")
        .map(str::to_owned)
        .context("node request failed")
}

fn peer_row(node: &Node, peer: EndpointId) -> Result<Option<Vec<String>>> {
    let prefix = format!("dev\t{peer}\t");
    Ok(ask(node, "snapshot")?
        .lines()
        .find(|line| line.starts_with(&prefix))
        .map(|line| line.split('\t').map(str::to_owned).collect()))
}

fn peer_is_online(node: &Node, peer: EndpointId, expected_name: &str) -> Result<bool> {
    let Some(row) = peer_row(node, peer)? else {
        return Ok(false);
    };
    // The snapshot is a versioned application protocol. Device name and version
    // come from the authenticated MeetHi/MeetWelcome exchange, not test seeding.
    Ok(row.len() >= 14
        && row[2] == "0"
        && row[3] == "0"
        && row[4] == "code"
        && row[5] == "online"
        && row[7] == PathKind::Direct.code().to_string()
        && row[9] == expected_name
        && !row[13].is_empty())
}

async fn wait_for(
    limit: Duration,
    description: &str,
    mut condition: impl FnMut() -> Result<bool>,
) -> Result<()> {
    timeout(limit, async {
        loop {
            if condition()? {
                return Ok::<_, anyhow::Error>(());
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .with_context(|| format!("timed out waiting for {description}"))?
}

async fn stop(node: &Node) -> Result<()> {
    timeout(STOP_TIMEOUT, node.stop())
        .await
        .context("node shutdown timed out")?;
    ensure!(node.is_closed(), "node endpoint remained open after stop");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn nodes_meet_by_code_without_saving_temporary_peers() -> Result<()> {
    let data = TestPairData::new()?;
    let controller = timeout(START_TIMEOUT, Node::start(data.options("controller")))
        .await
        .context("controller startup timed out")??;
    let host = match timeout(START_TIMEOUT, Node::start(data.options("host"))).await {
        Ok(Ok(host)) => host,
        result => {
            stop(&controller).await?;
            match result {
                Ok(Err(error)) => return Err(error).context("host startup failed"),
                Err(error) => return Err(error).context("host startup timed out"),
                Ok(Ok(_)) => unreachable!(),
            }
        }
    };

    let checks = async {
        ensure!(controller.id() != host.id(), "nodes must have distinct identities");
        let issued = ask(&host, "code")?;
        let (mut code, _) = ConnCode::find(&issued).context("host returned an invalid connection code")?;
        ensure!(code.device == host.id(), "connection code names the wrong host");
        ensure!(code.find == Find::Nowhere, "relay unexpectedly configured");
        // Preserve the host-issued token and identity. Limit this test to the
        // locally advertised IPv4 candidates to avoid unrelated IPv6 routes.
        code.addrs.retain(|addr| addr.is_ipv4() && !addr.ip().is_loopback());
        if code.addrs.is_empty() {
            bail!("this Node test requires an active non-loopback IPv4 interface; rc filters loopback candidates");
        }
        ask(&controller, &format!("paste\t{}", code.encode()))?;

        wait_for(CONNECT_TIMEOUT, "both nodes to report authenticated direct peers", || {
            Ok(peer_is_online(&controller, host.id(), "host")?
                && peer_is_online(&host, controller.id(), "controller")?)
        })
        .await?;
        data.ensure_not_saved("controller", host.id())?;
        data.ensure_not_saved("host", controller.id())?;

        stop(&host).await?;
        wait_for(OFFLINE_TIMEOUT, "controller to detect host departure", || {
            Ok(peer_row(&controller, host.id())?
                .is_none_or(|row| row.get(5).is_none_or(|status| status != "online")))
        })
        .await?;
        ensure!(!controller.is_closed(), "host departure stopped the controller");
        ensure!(controller.request("version").starts_with("ok\n"), "controller stopped responding");
        data.ensure_not_saved("controller", host.id())
    }
    .await;

    // Always stop both nodes, including when handshake or assertions fail.
    let (controller_stop, host_stop) = tokio::join!(stop(&controller), stop(&host));
    checks?;
    controller_stop?;
    host_stop?;
    Ok(())
}
