use super::{
    provider::{Input, Stream, map_error},
    *,
};
use tokio::{io::AsyncWriteExt, process::Command};

pub(super) fn configure(input: &Input, cmd: &mut Command) -> Result<String> {
    cmd.args([
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-mode",
        "dontAsk",
        "--tools",
        "Read,Glob,Grep",
        "--strict-mcp-config",
        "--setting-sources",
        "user",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ]);
    if let Some(model) = &input.model {
        cmd.arg("--model").arg(model);
    }
    let id = if let Some(id) = &input.ctx.resume {
        Uuid::parse_str(id).map_err(|_| error("resume_unavailable"))?;
        cmd.arg("--resume").arg(id);
        id.clone()
    } else {
        let id = Uuid::new_v4().to_string();
        cmd.arg("--session-id").arg(&id);
        id
    };
    Ok(id)
}

pub(super) async fn run(input: &Input, io: &mut Stream, id: &str) -> Result<()> {
    let mut stdin = io.stdin.take().ok_or_else(failed)?;
    stdin
        .write_all(input.text.as_bytes())
        .await
        .map_err(|_| failed())?;
    drop(stdin);
    let mut initialized = false;
    let mut partial = false;
    let mut emitted = false;
    let mut tools = HashMap::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    loop {
        let msg = if initialized {
            io.next().await?
        } else {
            tokio::time::timeout_at(deadline, io.next())
                .await
                .map_err(|_| failed())??
        };
        if !msg["parent_tool_use_id"].is_null() {
            continue;
        }
        if msg["type"] == "result" && (msg["is_error"] == true || msg["subtype"] != "success") {
            return Err(map_error(&msg, input.ctx.resume.is_some() && !initialized));
        }
        if msg["session_id"].as_str().is_some_and(|v| v != id) {
            return Err(error("resume_unavailable"));
        }
        if !initialized {
            if msg["type"] != "system" || msg["subtype"] != "init" {
                continue;
            }
            if msg["session_id"] != id {
                return Err(error("resume_unavailable"));
            }
            io.bind(id).await?;
            io.emit("turn.started", None, None, msg["model"].as_str())
                .await?;
            initialized = true;
            continue;
        }
        match msg["type"].as_str().unwrap_or_default() {
            "stream_event" => {
                let e = &msg["event"];
                match e["type"].as_str().unwrap_or_default() {
                    "message_start" => partial = false,
                    "content_block_delta" if e["delta"]["type"] == "text_delta" => {
                        io.delta(e["delta"]["text"].as_str().ok_or_else(failed)?)
                            .await?;
                        partial = true;
                        emitted = true;
                    }
                    _ => {}
                }
            }
            "assistant" | "user" => {
                if let Some(blocks) = msg["message"]["content"].as_array() {
                    for block in blocks {
                        match block["type"].as_str().unwrap_or_default() {
                            "text" if msg["type"] == "assistant" && !partial => {
                                io.delta(block["text"].as_str().unwrap_or_default()).await?;
                                emitted = true;
                            }
                            "tool_use" => {
                                let name = block["name"].as_str().unwrap_or("tool");
                                if let Some(key) = block["id"].as_str() {
                                    tools.insert(key.to_string(), name.to_string());
                                    io.emit("tool.started", None, Some(name), None).await?;
                                }
                            }
                            "tool_result" => {
                                if let Some(tool) =
                                    tools.remove(block["tool_use_id"].as_str().unwrap_or_default())
                                {
                                    io.emit("tool.finished", None, Some(&tool), None).await?;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "result" => {
                let usage = &msg["usage"];
                if let (Some(input_tokens), Some(output_tokens)) = (
                    usage["input_tokens"].as_u64(),
                    usage["output_tokens"].as_u64(),
                ) {
                    io.usage = Some(crate::TokenUsage {
                        scope: "turn".into(),
                        input_tokens,
                        output_tokens,
                    });
                }
                if !emitted {
                    io.delta(msg["result"].as_str().unwrap_or_default()).await?;
                }
                if msg["permission_denials"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
                {
                    return Err(error("approval_required"));
                }
                return Ok(());
            }
            _ => {}
        }
    }
}
