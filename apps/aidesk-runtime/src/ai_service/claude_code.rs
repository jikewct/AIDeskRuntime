use super::{
    provider::{Input, Stream, map_error},
    *,
};
use tokio::{io::AsyncWriteExt, process::Command};

fn base(cmd: &mut Command) {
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
}
pub(super) async fn efforts(path: &std::path::Path) -> Option<Vec<String>> {
    use tokio::io::AsyncReadExt;
    let mut child = process::command(path)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let _group = process::Group::attach(&child).ok()?;
    tokio::time::timeout(Duration::from_secs(4), async {
        let mut help = String::new();
        child
            .stdout
            .take()?
            .take(128 * 1024)
            .read_to_string(&mut help)
            .await
            .ok()?;
        if !child.wait().await.ok()?.success() {
            return None;
        }
        let (_, tail) = help.split_once("--effort ")?;
        let section = tail.split("--").next()?;
        let levels = ["low", "medium", "high", "xhigh", "max"]
            .into_iter()
            .filter(|level| {
                section
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|v| v == *level)
            })
            .map(String::from)
            .collect();
        Some(levels)
    })
    .await
    .ok()
    .flatten()
}
async fn discover(cmd: &mut Command) -> Result<Vec<Value>> {
    base(cmd);
    cmd.args(["--input-format", "stream-json", "--no-session-persistence"]);
    let mut child = cmd.spawn().map_err(|_| failed())?;
    let _group = process::Group::attach(&child)?;
    let mut io = provider::Wire::new(&mut child)?;
    io.write(
        json!({"type":"control_request","request_id":"models","request":{"subtype":"initialize"}}),
    )
    .await?;
    loop {
        let msg = io.next().await?;
        if msg["type"] == "control_response" && msg["response"]["request_id"] == "models" {
            return msg["response"]["response"]["models"]
                .as_array()
                .cloned()
                .ok_or_else(failed);
        }
    }
}
pub(super) async fn models(path: &std::path::Path) -> (Vec<crate::ModelInfo>, &'static str) {
    let mut cmd = process::command(path);
    let (levels, native) = tokio::join!(
        efforts(path),
        tokio::time::timeout(Duration::from_secs(7), discover(&mut cmd))
    );
    parse_models(levels, native.ok().and_then(Result::ok).unwrap_or_default())
}
fn parse_models(
    levels: Option<Vec<String>>,
    native: Vec<Value>,
) -> (Vec<crate::ModelInfo>, &'static str) {
    let mut models = vec![];
    for m in native {
        let Some(id) = m["value"].as_str() else {
            continue;
        };
        let supported = if levels.is_none() || m["supportsEffort"] == false {
            vec![]
        } else if let Some(list) = m["supportedEffortLevels"].as_array() {
            list.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        } else {
            levels.clone().unwrap_or_default()
        };
        models.push(crate::ModelInfo {
            id: id.into(),
            name: m["displayName"].as_str().unwrap_or(id).into(),
            description: m["description"].as_str().map(String::from),
            is_default: id == "default" || m["isDefault"] == true,
            reasoning_efforts: supported,
            default_reasoning_effort: m["defaultEffort"].as_str().map(String::from),
        });
    }
    if !models.is_empty() {
        return (models, "provider");
    }
    for id in ["sonnet", "opus", "haiku"] {
        models.push(crate::ModelInfo {
            id: id.into(),
            name: id.into(),
            description: None,
            is_default: false,
            reasoning_efforts: if id == "haiku" {
                vec![]
            } else {
                levels.clone().unwrap_or_default()
            },
            default_reasoning_effort: None,
        });
    }
    (models, "builtin")
}
#[test]
fn fallback_without_effort_flag() {
    let (list, source) = parse_models(None, vec![]);
    assert_eq!(source, "builtin");
    assert_eq!(list.len(), 3);
    assert!(list.iter().all(|m| m.reasoning_efforts.is_empty()));
}
pub(super) fn configure(input: &Input, cmd: &mut Command) -> Result<String> {
    base(cmd);
    if let Some(e) = &input.reasoning_effort {
        cmd.arg("--effort").arg(e);
    }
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

pub(super) async fn run(
    input: &Input,
    io: &mut Stream,
    wire: &mut provider::Wire,
    id: &str,
) -> Result<()> {
    let mut stdin = wire.stdin.take().ok_or_else(failed)?;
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
            wire.next().await?
        } else {
            tokio::time::timeout_at(deadline, wire.next())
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
            io.started(&msg["model"], &msg["effort"]).await?;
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
                                    io.emit("tool.started", None, Some(name)).await?;
                                }
                            }
                            "tool_result" => {
                                if let Some(tool) =
                                    tools.remove(block["tool_use_id"].as_str().unwrap_or_default())
                                {
                                    io.emit("tool.finished", None, Some(&tool)).await?;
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
