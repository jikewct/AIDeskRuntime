use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use iroh::{
    Endpoint,
    endpoint::{RelayMode, presets},
};
use rc_net::{
    frame::read_msg_into,
    net::{self, DialResult},
    read_msg,
};
use rc_proto::proto::Msg;
use tokio::time::timeout;

const TEST_ALPN: &[u8] = b"aidesk/test/rc-endpoint/1";
const START_TIMEOUT: Duration = Duration::from_secs(5);
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

async fn bind_endpoint() -> Result<Endpoint> {
    timeout(
        START_TIMEOUT,
        Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr("127.0.0.1:0")?
            .alpns(vec![TEST_ALPN.to_vec()])
            .transport_config(net::transport_config())
            .bind(),
    )
    .await
    .context("loopback endpoint startup timed out")?
    .context("bind loopback endpoint")
}

async fn exchange_messages(client: &Endpoint, server: &Endpoint) -> Result<()> {
    let server_addr = server
        .bound_sockets()
        .into_iter()
        .find(|addr| addr.ip().is_loopback() && addr.is_ipv4())
        .context("server did not bind an IPv4 loopback socket")?;

    let accept = async {
        server
            .accept()
            .await
            .context("server stopped before accepting a connection")?
            .await
            .context("server handshake failed")
    };
    let connect = async {
        let outcome = net::connect_with_fallback(
            client,
            server.id(),
            &[server_addr],
            &[],
            &[],
            TEST_ALPN,
            START_TIMEOUT,
            || None,
        )
        .await;
        ensure!(
            outcome.funnel.fallback_reason.is_none(),
            "loopback dial unexpectedly required a fallback"
        );
        match outcome.result {
            DialResult::Connected(connection) => Ok(connection),
            DialResult::Failed(error) => bail!("client handshake failed: {error}"),
            DialResult::TimedOut => bail!("client loopback dial timed out"),
        }
    };
    let (incoming, outgoing) = tokio::try_join!(accept, connect)?;
    ensure!(outgoing.remote_id() == server.id(), "wrong server identity");
    ensure!(incoming.remote_id() == client.id(), "wrong client identity");

    let respond = async {
        let (mut send, mut recv) = incoming
            .accept_bi()
            .await
            .context("accept control stream")?;
        for timestamp in [0x0102_0304_0506_0708, u64::MAX] {
            let request = read_msg(&mut recv).await.context("server read Ping")?;
            ensure!(request == Msg::Ping { t_us: timestamp }, "unexpected Ping");
            send.write_all(&Msg::Pong { t_us: timestamp }.encode())
                .await
                .context("server send Pong")?;
        }
        send.finish().context("finish server stream")?;
        Ok::<_, anyhow::Error>(())
    };
    let request = async {
        let (mut send, mut recv) = outgoing.open_bi().await.context("open control stream")?;
        let mut buffer = Vec::new();
        for timestamp in [0x0102_0304_0506_0708, u64::MAX] {
            send.write_all(&Msg::Ping { t_us: timestamp }.encode())
                .await
                .context("client send Ping")?;
            let reply = read_msg_into(&mut recv, &mut buffer)
                .await
                .context("client read Pong")?;
            ensure!(reply == Msg::Pong { t_us: timestamp }, "unexpected Pong");
        }
        send.finish().context("finish client stream")?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(respond, request)?;
    outgoing.close(0u32.into(), b"test complete");
    Ok(())
}

#[tokio::test(flavor = "current_thread")]
async fn loopback_endpoints_exchange_rc_messages() -> Result<()> {
    let (client, server) = tokio::try_join!(bind_endpoint(), bind_endpoint())?;
    let exchange = timeout(EXCHANGE_TIMEOUT, exchange_messages(&client, &server)).await;

    // Close both endpoints before reporting an exchange error or timeout.
    let cleanup = timeout(CLOSE_TIMEOUT, async {
        tokio::join!(client.close(), server.close());
    })
    .await;

    exchange.context("loopback connection or message exchange timed out")??;
    cleanup.context("loopback endpoint shutdown timed out")?;
    Ok(())
}
