use super::{
    provider::{Input, Stream, Wire, map_error},
    *,
};
use tokio::time::timeout;

async fn rpc(io: &mut Wire, id: u64, method: &str, params: Value) -> Result<Value> {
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
async fn reject_request(io: &mut Wire, msg: &Value) -> Result<()> {
    if let Some(id) = msg.get("id") {
        io.write(
            json!({"id":id,"error":{"code":-32601,"message":"Interactive requests disabled"}}),
        )
        .await?;
        return Err(error("approval_required"));
    }
    Ok(())
}
pub(super) fn configure(cmd: &mut tokio::process::Command) {
    cmd.args([
        "app-server",
        "--listen",
        "stdio://",
        "--disable",
        "hooks",
        "-c",
        "mcp_servers={}",
    ]);
}
pub(super) async fn initialize(io: &mut Wire) -> Result<()> {
    let client = json!({"name":"aidesk_runtime","title":"AIDesk Runtime","version":env!("CARGO_PKG_VERSION")});
    rpc(io, 1, "initialize", json!({"clientInfo":client})).await?;
    io.write(json!({"method":"initialized","params":{}}))
        .await?;
    Ok(())
}
pub(super) async fn models(io: &codex_pool::Instance) -> Result<Vec<crate::ModelInfo>> {
    let mut result = vec![];
    let mut cursor = Value::Null;
    for _ in 0..64 {
        let page = io
            .call("model/list", json!({"cursor":cursor,"limit":100}))
            .await?;
        for m in page["data"].as_array().ok_or_else(failed)? {
            if m["hidden"] == true {
                continue;
            }
            let key = m["model"]
                .as_str()
                .or_else(|| m["id"].as_str())
                .ok_or_else(failed)?;
            result.push(crate::ModelInfo {
                id: key.into(),
                name: m["displayName"].as_str().unwrap_or(key).into(),
                description: m["description"].as_str().map(String::from),
                is_default: m["isDefault"] == true,
                reasoning_efforts: m["supportedReasoningEfforts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|e| {
                        e["reasoningEffort"]
                            .as_str()
                            .or_else(|| e.as_str())
                            .map(String::from)
                    })
                    .collect(),
                default_reasoning_effort: m["defaultReasoningEffort"].as_str().map(String::from),
            });
        }
        cursor = page["nextCursor"].clone();
        if cursor.is_null() {
            return Ok(result);
        }
    }
    Err(failed())
}
pub(super) async fn run(input: &Input, io: &mut Stream) -> Result<()> {
    let instance = tokio::select! {
        _=input.cancel.cancelled()=>return Ok(()),
        result=input.pool.get(&input.executable,&input.remote,Some(&input.ctx.root))=>result?,
    };
    let server = &*instance;
    let cached = input.ctx.resume.as_ref().and_then(|id| {
        let loaded = server.loaded.lock().ok()?;
        let state = loaded.get(id)?;
        (state.root == input.ctx.root)
            .then(|| (id.clone(), state.model.clone(), state.effort.clone()))
    });
    let (tid, base_model, base_effort) = if let Some(cached) = cached {
        cached
    } else {
        let mut params =
            json!({"cwd":input.ctx.root,"sandbox":"read-only","approvalPolicy":"never"});
        let method = if let Some(id) = &input.ctx.resume {
            params["threadId"] = json!(id);
            "thread/resume"
        } else {
            "thread/start"
        };
        let thread = tokio::select! {
            _=input.cancel.cancelled()=>return Ok(()),
            r=server.call(method,params)=>r?,
        };
        let tid = thread["thread"]["id"].as_str().ok_or_else(failed)?;
        if input.ctx.resume.as_deref().is_some_and(|s| s != tid) {
            return Err(error("resume_unavailable"));
        }
        io.bind(tid).await?;
        let model = thread["model"].clone();
        let effort = thread["reasoningEffort"].clone();
        server.loaded.lock().map_err(|_| failed())?.insert(
            tid.into(),
            codex_pool::Loaded {
                root: input.ctx.root.clone(),
                model: model.clone(),
                effort: effort.clone(),
            },
        );
        (tid.to_owned(), model, effort)
    };
    // Register before writing turn/start. Notifications may precede the reply.
    let mut route = server.route(&tid)?;
    if input.cancel.is_cancelled() {
        return Ok(());
    }
    let mut params =
        json!({"threadId":tid,"cwd":input.ctx.root,"input":[{"type":"text","text":input.text}]});
    let model = input
        .model
        .as_ref()
        .map(|m| json!(m))
        .unwrap_or(base_model.clone());
    if !model.is_null() {
        params["model"] = model.clone()
    }
    let effort = input
        .reasoning_effort
        .as_ref()
        .map(|e| json!(e))
        .unwrap_or_else(|| {
            if model == base_model {
                base_effort
            } else {
                Value::Null
            }
        });
    if !effort.is_null() {
        params["effort"] = effort.clone()
    }
    let turn = server.call("turn/start", params).await?;
    let turn_id = turn["turn"]["id"].as_str().ok_or_else(failed)?;
    let mut completed = false;
    let result = tokio::select! {
        _=input.cancel.cancelled()=>Ok(()),
        _=tokio::time::sleep(Duration::from_secs(1800))=>Err(failed()),
        result=consume(io,&mut route,&tid,turn_id,&model,&effort,&mut completed)=>result
    };
    if !completed && !server.stop.is_cancelled() {
        let interrupt = async {
            let call = server.call("turn/interrupt", json!({"threadId":tid,"turnId":turn_id}));
            tokio::pin!(call);
            let mut replied = false;
            loop {
                tokio::select! {
                    _=&mut call,if !replied=>replied=true,
                    msg=route.rx.recv()=>{
                        let Some(msg)=msg else{return false};
                        if msg["method"]=="turn/completed" && msg["params"]["turn"]["id"]==turn_id{return true}
                    }
                }
            }
        };
        // Do not leave a detached turn executing once the lease is released.
        if !timeout(Duration::from_secs(3), interrupt)
            .await
            .unwrap_or(false)
        {
            server.stop.cancel()
        }
    }
    result
}

async fn consume(
    io: &mut Stream,
    route: &mut codex_pool::Route<'_>,
    tid: &str,
    turn_id: &str,
    model: &Value,
    effort: &Value,
    completed: &mut bool,
) -> Result<()> {
    io.started(model, effort).await?;
    let mut seen = std::collections::HashSet::new();
    loop {
        let msg = route.rx.recv().await.ok_or_else(failed)?;
        if msg.get("id").is_some() {
            return Err(error("approval_required"));
        }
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
                        )
                        .await?;
                    }
                    _ => {}
                }
            }
            "turn/completed" if p["turn"]["id"] == turn_id => {
                *completed = true;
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
