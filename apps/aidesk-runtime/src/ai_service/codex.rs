use super::{
    provider::{Input, Stream, map_error},
    *,
};
use tokio::time::timeout;

async fn rpc(io: &mut Stream, id: u64, method: &str, params: Value) -> Result<Value> {
    timeout(Duration::from_secs(40), async {
        io.write(json!({"id":id,"method":method,"params":params}))
            .await?;
        loop {
            let msg = io.next().await?;
            if msg.get("method").is_some() {
                reject_request(io, &msg).await?;
                continue;
            }
            if msg["id"] != id {
                continue;
            }
            if let Some(e) = msg.get("error") {
                return Err(map_error(e, method == "thread/resume"));
            }
            return msg.get("result").cloned().ok_or_else(failed);
        }
    })
    .await
    .map_err(|_| failed())?
}
async fn reject_request(io: &mut Stream, msg: &Value) -> Result<()> {
    if let Some(id) = msg.get("id") {
        io.write(
            json!({"id":id,"error":{"code":-32601,"message":"Interactive requests disabled"}}),
        )
        .await?;
        return Err(error("approval_required"));
    }
    Ok(())
}
pub(super) async fn run(
    input: &Input,
    io: &mut Stream,
    interrupt: &mut Option<Value>,
) -> Result<()> {
    let client = json!({"name":"aidesk_runtime","title":"AIDesk Runtime","version":env!("CARGO_PKG_VERSION")});
    rpc(io, 1, "initialize", json!({"clientInfo":client})).await?;
    io.write(json!({"method":"initialized","params":{}}))
        .await?;
    let mut params = json!({"cwd":input.ctx.root,"sandbox":"read-only","approvalPolicy":"never"});
    if let Some(m) = &input.model {
        params["model"] = json!(m)
    }
    let method = if let Some(id) = &input.ctx.resume {
        params["threadId"] = json!(id);
        "thread/resume"
    } else {
        "thread/start"
    };
    let thread = rpc(io, 2, method, params).await?;
    let tid = thread["thread"]["id"].as_str().ok_or_else(failed)?;
    if input.ctx.resume.as_deref().is_some_and(|s| s != tid) {
        return Err(error("resume_unavailable"));
    }
    io.bind(tid).await?;
    let turn = rpc(
        io,
        3,
        "turn/start",
        json!({"threadId":tid,"input":[{"type":"text","text":input.text}]}),
    )
    .await?;
    let turn_id = turn["turn"]["id"].as_str().ok_or_else(failed)?;
    *interrupt =
        Some(json!({"id":4,"method":"turn/interrupt","params":{"threadId":tid,"turnId":turn_id}}));
    io.emit("turn.started", None, None, thread["model"].as_str())
        .await?;
    let mut seen = std::collections::HashSet::new();
    loop {
        let msg = io.next().await?;
        reject_request(io, &msg).await?;
        let p = &msg["params"];
        if p["threadId"] != tid || p["turnId"].as_str().is_some_and(|id| id != turn_id) {
            continue;
        }
        match msg["method"].as_str().unwrap_or_default() {
            "thread/tokenUsage/updated" => {
                let usage = &p["tokenUsage"]["total"];
                if let (Some(input_tokens), Some(output_tokens)) = (
                    usage["inputTokens"].as_u64(),
                    usage["outputTokens"].as_u64(),
                ) {
                    io.usage = Some(crate::TokenUsage {
                        scope: "thread".into(),
                        input_tokens,
                        output_tokens,
                    });
                }
            }
            "item/agentMessage/delta" => {
                seen.insert(p["itemId"].as_str().unwrap_or_default().to_owned());
                io.delta(p["delta"].as_str().ok_or_else(failed)?).await?;
            }
            "item/started" | "item/completed" => {
                let item = &p["item"];
                let end = msg["method"] == "item/completed";
                match item["type"].as_str().unwrap_or_default() {
                    "agentMessage"
                        if end && !seen.contains(item["id"].as_str().unwrap_or_default()) =>
                    {
                        io.delta(item["text"].as_str().unwrap_or_default()).await?;
                    }
                    tool @ ("commandExecution" | "fileChange" | "mcpToolCall" | "webSearch"
                    | "dynamicToolCall") => {
                        io.emit(
                            if end { "tool.finished" } else { "tool.started" },
                            None,
                            Some(tool),
                            None,
                        )
                        .await?;
                    }
                    _ => {}
                }
            }
            "turn/completed" if p["turn"]["id"] == turn_id => {
                return if p["turn"]["status"] == "completed" {
                    Ok(())
                } else {
                    Err(map_error(&p["turn"]["error"], false))
                };
            }
            "error" if p["willRetry"] != true => return Err(map_error(&p["error"], false)),
            _ => {}
        }
    }
}
