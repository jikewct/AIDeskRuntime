//! Authenticated AI stream. After upgrade only typed AI operations can cross it.
use crate::{
    ai_service::{self, AIService, Operation},
    ipc,
    runtime_api::{ApiError, RuntimeApi},
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    sync::mpsc,
    task::JoinSet,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

pub(crate) async fn read(r: &mut (impl AsyncRead + Unpin), max: usize) -> Result<Value> {
    let n = r.read_u32().await? as usize;
    ensure!(n > 0 && n <= max, "invalid frame length");
    let mut bytes = vec![0; n];
    r.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}
pub(crate) async fn write(
    w: &mut (impl AsyncWrite + Unpin),
    value: &Value,
    max: usize,
) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= max, "frame too large");
    timeout(Duration::from_secs(10), async {
        w.write_u32(bytes.len() as u32).await?;
        w.write_all(&bytes).await
    })
    .await??;
    Ok(())
}
fn response(id: &str, r: Result<Value, ApiError>) -> Value {
    match r {
        Ok(result) => json!({"type":"response","id":id,"result":result}),
        Err(error) => json!({"type":"response","id":id,"error":error}),
    }
}
pub(crate) async fn accept(
    mut tcp: tokio::net::TcpStream,
    api: Arc<RuntimeApi>,
    hello: Value,
) -> Result<()> {
    tcp.set_nodelay(true)?;
    let id = hello["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .context("invalid id")?;
    let route = async {
        let params = &hello["params"];
        if hello["version"] != 1 || params["protocol"] != 1 {
            return Err(ai_service::error("unsupported_version"));
        }
        let invalid = || ai_service::error("invalid_params");
        let expected = params.get("expected_endpoint_id");
        let Some(code) = params.get("device_code") else {
            if expected.is_some() {
                return Err(invalid());
            }
            return Ok(None);
        };
        let code = code.as_str().ok_or_else(invalid)?;
        crate::device_api::protocol::validate_code(code)?;
        let target = api.devices.resolve_endpoint(code.to_owned()).await?;
        if expected.is_some_and(|v| v != &target) {
            return Err(ApiError::new("conflict", "Device identity changed"));
        }
        if target == api.devices.identity().endpoint_id {
            return Err(invalid());
        }
        let network = || ApiError::new("network_error", "Cannot open remote AI stream");
        let node = api.devices.node.upgrade().ok_or_else(network)?;
        let mut stream = node.open_ai_stream(&target).await.map_err(|_| network())?;
        write(
            &mut stream,
            &json!({"version":1,"id":id,"method":"ai.connect","params":{"protocol":1}}),
            65536,
        )
        .await
        .map_err(|_| network())?;
        Ok(Some((stream, target)))
    }
    .await;
    match route {
        Err(e) => write(&mut tcp, &response(id, Err(e)), ipc::LIMIT).await,
        Ok(Some((mut remote, target))) => {
            // Pin the authenticated QUIC destination for subsequent reconnects.
            let mut ack = timeout(Duration::from_secs(10), read(&mut remote, ipc::LIMIT)).await??;
            if ack["result"]["protocol"] == 1 {
                ack["result"]["endpoint_id"] = json!(target);
            }
            write(&mut tcp, &ack, ipc::LIMIT).await?;
            tokio::io::copy_bidirectional(&mut tcp, &mut remote).await?;
            Ok(())
        }
        Ok(None) => run(Box::new(tcp), api.ai.clone(), None, || true, id).await,
    }
}
pub(crate) async fn serve(
    mut stream: aidesk_rc::AiStream,
    ai: Arc<AIService>,
    remote: ai_service::Peer,
    auth: impl Fn() -> bool + Send + Sync,
) -> Result<()> {
    let hello = timeout(Duration::from_secs(10), read(&mut stream, 65536)).await??;
    let id = hello["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128)
        .context("invalid id")?;
    ensure!(
        hello["method"] == "ai.connect"
            && hello["version"] == 1
            && hello["params"]["protocol"] == 1,
        "bad handshake"
    );
    run(stream, ai, remote, auth, id).await
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscribe {
    project_id: String,
    session_id: String,
    #[serde(default)]
    after_seq: u64,
}
type Out = mpsc::Sender<Value>;
async fn push(out: &Out, msg: Value) -> Result<()> {
    out.send(msg).await.map_err(|_| anyhow::anyhow!("closed"))
}

async fn follow(
    ai: Arc<AIService>,
    remote: ai_service::Peer,
    sub: Subscribe,
    id: &str,
    out: &Out,
) -> Result<(), ApiError> {
    let Subscribe {
        project_id,
        session_id,
        mut after_seq,
    } = sub;
    // The snapshot and receiver are taken under the same session lock.
    let (mut status, mut changed) = ai
        .observe(project_id.clone(), session_id.clone(), remote.clone())
        .await?;
    if after_seq > status["last_seq"].as_u64().unwrap_or_default() {
        return Err(ai_service::error("invalid_params"));
    }
    let closed = || ai_service::error("busy");
    let mut snapshot = status.clone();
    snapshot["subscription_id"] = json!(id);
    out.send(response(id, Ok(snapshot)))
        .await
        .map_err(|_| closed())?;
    let mut previous = status.clone();
    loop {
        let through = status["last_seq"].as_u64().unwrap_or_default();
        while after_seq < through {
            let page = ai
                .execute(
                    Operation::Events {
                        project_id: project_id.clone(),
                        session_id: session_id.clone(),
                        after_seq,
                        limit: (through - after_seq).min(100) as usize,
                        wait_ms: 0,
                    },
                    remote.clone(),
                )
                .await?;
            let events = page["events"].as_array().ok_or_else(closed)?;
            if events.is_empty() {
                return Err(ai_service::error("transcript_error"));
            }
            for event in events {
                out.send(json!({"type":"event","subscription_id":id,"event":event}))
                    .await
                    .map_err(|_| closed())?;
                after_seq += 1;
            }
        }
        // Delta frames already carry seq. Send a separate snapshot only when
        // lifecycle or configuration fields have changed.
        if [
            "state",
            "provider",
            "active_turn_id",
            "last_turn_id",
            "error_code",
            "model",
            "reasoning_effort",
        ]
        .iter()
        .any(|field| previous[*field] != status[*field])
        {
            out.send(json!({"type":"status","subscription_id":id,"status":status}))
                .await
                .map_err(|_| closed())?;
        }
        changed.changed().await.map_err(|_| closed())?;
        previous = status;
        status = ai
            .execute(
                Operation::Status {
                    project_id: project_id.clone(),
                    session_id: session_id.clone(),
                },
                remote.clone(),
            )
            .await?;
    }
}
async fn run(
    mut stream: aidesk_rc::AiStream,
    ai: Arc<AIService>,
    remote: ai_service::Peer,
    auth: impl Fn() -> bool + Send + Sync,
    id: &str,
) -> Result<()> {
    if !auth() {
        return write(
            &mut stream,
            &response(id, Err(ai_service::error("forbidden"))),
            ipc::LIMIT,
        )
        .await;
    }
    write(
        &mut stream,
        &response(id, Ok(json!({"protocol":1}))),
        ipc::LIMIT,
    )
    .await?;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (out, mut outgoing) = mpsc::channel::<Value>(32);
    let send = async {
        while let Some(frame) = outgoing.recv().await {
            ensure!(auth(), "access revoked");
            write(&mut writer, &frame, ipc::LIMIT).await?;
        }
        Ok(())
    };
    let receive = async {
        let mut tasks = JoinSet::new();
        let mut subs = HashMap::<String, CancellationToken>::new();
        loop {
            let frame = timeout(Duration::from_secs(45), read(&mut reader, 65536)).await??;
            ensure!(auth(), "access revoked");
            while tasks.try_join_next().is_some() {}
            subs.retain(|_, token| !token.is_cancelled());
            if frame["type"] == "ping" {
                push(&out, json!({"type":"pong"})).await?;
                continue;
            }
            if frame["type"] == "pong" {
                continue;
            }
            ensure!(frame["type"] == "request", "expected request");
            let id = frame["id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 128)
                .context("bad id")?
                .to_string();
            let params = &frame["params"];
            let method = frame["method"].as_str().context("bad method")?;
            let invalid = || ai_service::error("invalid_params");
            if method == "ai.unsubscribe" {
                let ok = params["subscription_id"]
                    .as_str()
                    .and_then(|k| subs.remove(k))
                    .map(|t| {
                        t.cancel();
                        json!({})
                    })
                    .ok_or_else(invalid);
                push(&out, response(&id, ok)).await?;
            } else if tasks.len() >= 64 {
                push(&out, response(&id, Err(ai_service::error("busy")))).await?;
            } else if method == "ai.subscribe" {
                let Ok(sub) = serde_json::from_value::<Subscribe>(params.clone()) else {
                    push(&out, response(&id, Err(invalid()))).await?;
                    continue;
                };
                ensure!(!subs.contains_key(&id), "duplicate subscription");
                let token = CancellationToken::new();
                subs.insert(id.clone(), token.clone());
                let out = out.clone();
                let ai = ai.clone();
                let remote = remote.clone();
                tasks.spawn(async move{
                    tokio::select!{
                        _=token.cancelled()=>{},
                        result=follow(ai,remote,sub,&id,&out)=>{
                            if let Err(e)=result{
                                let _=out.send(json!({"type":"error","id":id,"subscription_id":id,"error":e})).await;
                            }
                        }
                    }
                    token.cancel();
                });
            } else {
                let op = serde_json::from_value(json!({"method":method,"params":params}));
                let out = out.clone();
                let ai = ai.clone();
                let remote = remote.clone();
                tasks.spawn(async move {
                    let result = match op {
                        Ok(op) => ai.execute(op, remote).await,
                        Err(_) => Err(invalid()),
                    };
                    let _ = out.send(response(&id, result)).await;
                });
            }
        }
    };
    tokio::select! {
        _=ai.stopped()=>Ok(()),
        r=send=>r,
        r=receive=>r,
    }
}
