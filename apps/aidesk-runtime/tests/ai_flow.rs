mod common;
#[path = "common/pair.rs"]
mod pairing;
use aidesk_runtime::{Chat, ConfigPatch, Host, Provider, RemoteError, RuntimeClient, SendOptions};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{env, fs, io::Read, process::Command, time::Duration};

// This integration executable doubles as a deterministic provider. The test process
// receives its own environment, so tests never change the user's provider configuration.
fn main() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("app-server") => fake_codex(),
        Some("-p") => fake_claude(&args),
        Some("--help") => {
            println!("--effort <level> low high");
            Ok(())
        }
        Some("--version") => {
            println!("fixture 1.0");
            Ok(())
        }
        Some("--exercise") => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(async { tokio::time::timeout(Duration::from_secs(90), exercise()).await? })
        }
        _ => {
            let exe = env::current_exe()?;
            let status = Command::new(&exe)
                .arg("--exercise")
                .env("AIDESK_CODEX_BIN", &exe)
                .env("AIDESK_CLAUDE_BIN", &exe)
                .env("AIDESK_REMOTE_CODEX_BIN", &exe)
                .env_remove("AIDESK_REMOTE_CLAUDE_BIN")
                .status()?;
            ensure!(status.success(), "AI integration failed");
            Ok(())
        }
    }
}
fn receive() -> Result<Value> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(serde_json::from_str(&line)?)
}
fn send(v: Value) {
    println!("{v}")
}
fn fake_codex() -> Result<()> {
    ensure!(receive()?["method"] == "initialize");
    send(json!({"id":1,"result":{}}));
    ensure!(receive()?["method"] == "initialized");
    let mut threads = std::collections::HashMap::<String, (String, bool)>::new();
    loop {
        let req = receive()?;
        let id = &req["id"];
        let params = &req["params"];
        match req["method"].as_str().unwrap() {
            "model/list" if params["cursor"].is_null() => send(
                json!({"id":id,"result":{"data":[{"id":"one","model":"fixture","displayName":"Fixture","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"low"},{"reasoningEffort":"high"}],"defaultReasoningEffort":"low"}],"nextCursor":"more"}}),
            ),
            "model/list" => {
                ensure!(params["cursor"] == "more");
                send(json!({"id":id,"result":{"data":[{"id":"two"}]}}));
            }
            "thread/start" | "thread/resume" => {
                let root = params["cwd"].as_str().unwrap();
                ensure!(std::path::Path::new(root).join(".ai/sessions").is_dir());
                ensure!(params["sandbox"] == "read-only");
                let resume = req["method"] == "thread/resume";
                let tid = params["threadId"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                ensure!(
                    threads.insert(tid.clone(), (root.into(), resume)).is_none(),
                    "redundant resume"
                );
                send(json!({"id":id,"result":{"thread":{"id":tid},"model":"fixture"}}));
            }
            "turn/start" | "turn/interrupt" => {
                let tid = params["threadId"].as_str().unwrap();
                let (root, continued) = threads.get_mut(tid).unwrap();
                let turn = params["turnId"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
                if req["method"] == "turn/interrupt" {
                    fs::write(std::path::Path::new(root).join("interrupted"), "ok")?;
                    send(json!({"id":id,"result":{}}));
                } else {
                    ensure!(params["cwd"] == root.as_str());
                    let text = params["input"][0]["text"].as_str().unwrap();
                    if text == "crash" {
                        return Ok(());
                    }
                    if text == "hello" || text == "again" {
                        ensure!(params["model"] == "fixture");
                        ensure!(params["effort"] == if text == "hello" { "high" } else { "low" });
                    }
                    let answer = if text == "pid" {
                        std::process::id().to_string()
                    } else if *continued {
                        "continued".into()
                    } else {
                        "first".into()
                    };
                    *continued = true;
                    if text != "wait" {
                        // A legal early notification must survive RPC response routing.
                        send(
                            json!({"method":"item/agentMessage/delta","params":{"threadId":tid,"turnId":turn,"itemId":"one","delta":answer}}),
                        );
                    }
                    send(json!({"id":id,"result":{"turn":{"id":turn}}}));
                    if text == "wait" {
                        continue;
                    }
                }
                send(
                    json!({"method":"turn/completed","params":{"threadId":tid,"turn":{"id":turn,"status":"completed"}}}),
                );
            }
            _ => anyhow::bail!("unexpected RPC"),
        }
    }
}
fn fake_claude(args: &[String]) -> Result<()> {
    if args.iter().any(|a| a == "--input-format") {
        ensure!(receive()?["request"]["subtype"] == "initialize");
        send(
            json!({"type":"control_response","response":{"request_id":"models","response":{"models":[{"value":"fixture","supportedEffortLevels":["low","high"]}]}}}),
        );
        return Ok(());
    }
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
    if text == "hello" || text == "again" {
        ensure!(args.windows(2).any(|a| a == ["--model", "fixture"]));
        ensure!(
            args.windows(2)
                .any(|a| a == ["--effort", if text == "hello" { "high" } else { "low" }])
        );
    }
    let i = args
        .iter()
        .position(|v| v == "--session-id" || v == "--resume")
        .unwrap();
    let id = &args[i + 1];
    let answer = if args[i] == "--resume" {
        "continued"
    } else {
        "first"
    };
    send(json!({"type":"system","subtype":"init","session_id":id,"model":"fixture"}));
    if text == "wait" {
        std::thread::sleep(Duration::from_secs(60));
    }
    send(
        json!({"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":answer}}}),
    );
    send(
        json!({"type":"assistant","message":{"content":[{"type":"text","text":answer},{"type":"thinking","thinking":"private"}]}}),
    );
    send(json!({"type":"result","session_id":id,"subtype":"success","result":answer}));
    Ok(())
}
fn code(e: anyhow::Error) -> String {
    e.downcast::<RemoteError>().unwrap().code
}
async fn consume(
    chat: &Chat<'_>,
    id: uuid::Uuid,
    mut cursor: u64,
    expected: &str,
) -> Result<String> {
    let mut body = String::new();
    loop {
        let page = chat.events_page(cursor, 500, 2).await?;
        for e in &page.events {
            assert_eq!(e.seq, cursor + 1);
            cursor = e.seq;
            if e.kind == "assistant.delta" {
                body.push_str(e.text.as_deref().unwrap());
            }
            if e.turn_id == id && e.terminal() {
                assert_eq!(e.kind, expected, "{e:?}");
                return Ok(body);
            }
        }
    }
}
async fn stream_body(
    stream: &mut aidesk_runtime::AiSubscription,
    id: uuid::Uuid,
    end: &str,
) -> Result<String> {
    let mut body = String::new();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(8), stream.recv())
            .await??
            .unwrap();
        assert_eq!(e.turn_id, id);
        if e.kind == "assistant.delta" {
            body.push_str(e.text.as_deref().unwrap())
        }
        if e.terminal() {
            assert_eq!(e.kind, end, "{e:?}");
            return Ok(body);
        }
    }
}
async fn exercise() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let target = dir.path().join("host");
    let root = dir.path().join("普通 目录");
    fs::create_dir(&root)?;
    let host = Host::start(common::service(&target).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(&target)).await?;
    let projects = client.projects(None);
    let p = projects.open(root.to_str().unwrap()).await?;
    let ai = client.ai(None);
    assert!(
        ai.providers()
            .await?
            .iter()
            .all(|p| p.version.as_deref() == Some("1.0"))
    );
    let second_root = dir.path().join("second");
    fs::create_dir(&second_root)?;
    let p2 = projects.open(second_root.to_str().unwrap()).await?;
    let sa = projects.create_session(&p.id, None).await?;
    let sb = projects.create_session(&p2.id, None).await?;
    let a = ai.session(&p.id, &sa.id);
    let b = ai.session(&p2.id, &sb.id);
    let mut first = a.subscribe(0).await?;
    let mut second = b.subscribe(0).await?;
    let viewer = RuntimeClient::connect(Some(&target)).await?;
    let mut mirror = viewer.ai(None).session(&p.id, &sa.id).subscribe(0).await?;
    let (ra, rb) = tokio::join!(
        a.send("pid", SendOptions::new(Provider::Codex)),
        b.send("pid", SendOptions::new(Provider::Codex))
    );
    let (ta, tb) = (ra?, rb?);
    let pid = stream_body(&mut first, ta.turn_id, "turn.completed").await?;
    assert!(!pid.is_empty());
    assert_eq!(
        pid,
        stream_body(&mut second, tb.turn_id, "turn.completed").await?
    );
    assert_eq!(
        pid,
        stream_body(&mut mirror, ta.turn_id, "turn.completed").await?
    );
    mirror.unsubscribe().await?;
    assert_eq!(
        code(a.subscribe(u64::MAX).await.err().unwrap()),
        "invalid_params"
    );
    b.configure(ConfigPatch {
        model: Some(Some("fixture".into())),
        reasoning_effort: None,
    })
    .await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let aidesk_runtime::AiStreamEvent::Status(s) = second.next().await?
                && s.model.as_deref() == Some("fixture")
            {
                return Ok::<(), anyhow::Error>(());
            }
        }
    })
    .await??;
    // Deliberately leave a subscriber idle past its 256-frame buffer.
    let slow_session = projects.create_session(&p.id, None).await?;
    let slow_chat = ai.session(&p.id, &slow_session.id);
    let slow_turn = uuid::Uuid::new_v4();
    let mut history = String::new();
    for seq in 1..=320 {
        let kind = match seq {
            1 => "turn.accepted",
            320 => "turn.completed",
            _ => "assistant.delta",
        };
        let event = json!({"seq":seq,"turn_id":slow_turn,"ts":5,"v":1,"type":kind,"text":"x"});
        history.push_str(&format!("{event}\n"));
    }
    fs::write(
        root.join(format!(".ai/sessions/{}.jsonl", slow_session.id)),
        history,
    )?;
    let mut slow = slow_chat.subscribe(0).await?;
    let hold = a.send("wait", SendOptions::default()).await?;
    while first.recv().await?.unwrap().kind != "turn.started" {}
    for _ in 0..10 {
        let t = b.send("pid", SendOptions::default()).await?;
        assert_eq!(
            pid,
            stream_body(&mut second, t.turn_id, "turn.completed").await?
        );
    }
    assert_eq!(
        stream_body(&mut slow, slow_turn, "turn.completed").await?,
        "x".repeat(318)
    );
    drop(slow);
    let other_hold = b.send("wait", SendOptions::default()).await?;
    while second.recv().await?.unwrap().kind != "turn.started" {}
    a.cancel(&hold.turn_id).await?;
    stream_body(&mut first, hold.turn_id, "turn.cancelled").await?;
    assert_eq!(b.status().await?.active_turn_id, Some(other_hold.turn_id));
    b.cancel(&other_hold.turn_id).await?;
    stream_body(&mut second, other_hold.turn_id, "turn.cancelled").await?;
    let cursor = b.status().await?.last_seq;
    drop(second);
    let crash = b.send("crash", SendOptions::default()).await?;
    let mut replay = b.subscribe(cursor).await?;
    stream_body(&mut replay, crash.turn_id, "turn.failed").await?;
    let recovered = b.send("pid", SendOptions::default()).await?;
    assert_ne!(
        pid,
        stream_body(&mut replay, recovered.turn_id, "turn.completed").await?
    );
    // Keep this subscription alive across a Host restart and IPC token change.
    drop(first);
    let mut sessions = Vec::new();
    for kind in [Provider::Codex, Provider::ClaudeCode] {
        let s = projects.create_session(&p.id, None).await?;
        let chat = ai.session(&p.id, &s.id);
        assert_eq!(chat.status().await?.state, "idle");
        let list = ai.models(kind, false).await?;
        assert_eq!(list.source, "provider");
        assert!(!list.cached);
        assert_eq!(list.models[0].reasoning_efforts, ["low", "high"]);
        if kind == Provider::Codex {
            assert_eq!(list.models.len(), 2);
        }
        assert!(ai.models(kind, false).await?.cached);
        assert!(!ai.models(kind, true).await?.cached);
        chat.configure(ConfigPatch {
            model: Some(Some("fixture".into())),
            reasoning_effort: Some(Some("high".into())),
        })
        .await?;
        let opts = SendOptions::new(kind);
        let first = chat.send("hello", opts.clone()).await?;
        chat.configure(ConfigPatch {
            model: None,
            reasoning_effort: Some(Some("low".into())),
        })
        .await?;
        assert_eq!(
            projects.get_session(&p.id, &s.id).await?.model.as_deref(),
            Some("fixture")
        );
        let mut conflict = opts.clone();
        conflict.reasoning_effort = Some("low".into());
        assert_eq!(
            code(chat.send("hello", conflict).await.unwrap_err()),
            "conflict"
        );
        assert_eq!(
            chat.send("hello", opts.clone()).await?.turn_id,
            first.turn_id
        );
        assert_eq!(
            code(chat.send("conflict", opts).await.unwrap_err()),
            "conflict"
        );
        assert_eq!(
            consume(&chat, first.turn_id, 0, "turn.completed").await?,
            "first"
        );
        assert_eq!(chat.status().await?.provider, Some(kind));
        assert_eq!(
            code(chat.events(0, 5001).await.unwrap_err()),
            "invalid_params"
        );
        let invalid = ConfigPatch {
            model: None,
            reasoning_effort: Some(Some("bogus".into())),
        };
        assert_eq!(
            code(chat.configure(invalid).await.unwrap_err()),
            "invalid_params"
        );
        let cursor = chat.status().await?.last_seq;
        let temporary = SendOptions {
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };
        let turn = chat.send("override", temporary).await?;
        consume(&chat, turn.turn_id, cursor, "turn.completed").await?;
        let page = chat.events(cursor, 0).await?;
        assert_eq!(page.events[0].reasoning_effort.as_deref(), Some("high"));
        assert_eq!(
            chat.status().await?.reasoning_effort.as_deref(),
            Some("low")
        );
        let other = if kind == Provider::Codex {
            Provider::ClaudeCode
        } else {
            Provider::Codex
        };
        assert_eq!(
            code(
                chat.send("wrong", SendOptions::new(other))
                    .await
                    .unwrap_err()
            ),
            "provider_mismatch"
        );
        let file = root.join(format!(".ai/sessions/{}.jsonl", s.id));
        let history = fs::read_to_string(&file)?;
        assert!(!history.contains("private") && !history.contains("native"));
        sessions.push((s.id, kind));
    }
    host.stop().await;
    let host = Host::start(common::service(&target).await?, &[]).await?;
    let client = RuntimeClient::connect(Some(&target)).await?;
    let ai = client.ai(None);
    let after_restart = ai
        .session(&p2.id, &sb.id)
        .send("pid", SendOptions::default())
        .await?;
    let body = stream_body(&mut replay, after_restart.turn_id, "turn.completed").await?;
    assert!(!body.is_empty());
    drop(replay);
    for (id, kind) in &sessions {
        let chat = ai.session(&p.id, id);
        let cursor = chat.status().await?.last_seq;
        assert_eq!(
            chat.status().await?.reasoning_effort.as_deref(),
            Some("low")
        );
        let next = chat.send("again", SendOptions::default()).await?;
        assert_eq!(
            consume(&chat, next.turn_id, cursor, "turn.completed").await?,
            "continued"
        );
        let cursor = chat.status().await?.last_seq;
        let waiting = chat.send("wait", SendOptions::default()).await?;
        while chat.status().await?.state == "starting" {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            code(chat.send("busy", SendOptions::default()).await.unwrap_err()),
            "busy"
        );
        assert_eq!(
            code(client.projects(None).remove(&p.id).await.unwrap_err()),
            "busy"
        );
        assert_eq!(
            code(
                client
                    .projects(None)
                    .remove_session(&p.id, id)
                    .await
                    .unwrap_err()
            ),
            "busy"
        );
        assert_eq!(chat.cancel(&next.turn_id).await?.state, "completed");
        chat.cancel(&waiting.turn_id).await?;
        consume(&chat, waiting.turn_id, cursor, "turn.cancelled").await?;
        if *kind == Provider::Codex {
            assert!(root.join("interrupted").exists());
        }
    }
    let cli = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
        .arg("--data-dir")
        .arg(&target)
        .args(["ai", "status", &p.id, &sessions[0].0])
        .output()?;
    assert!(cli.status.success(), "{:?}", cli.stderr);
    assert_eq!(
        serde_json::from_slice::<Value>(&cli.stdout)?["state"],
        "cancelled"
    );
    let output = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
        .arg("--data-dir")
        .arg(&target)
        .args(["ai", "models", "--provider", "codex", "--refresh"])
        .output()?;
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&output.stdout)?["models"][0]["id"],
        "fixture"
    );
    let projects = client.projects(None);
    let extra = projects.create_session(&p.id, None).await?;
    let output = Command::new(env!("CARGO_BIN_EXE_aidesk-runtime"))
        .arg("--data-dir")
        .arg(&target)
        .args([
            "ai",
            "configure",
            &p.id,
            &extra.id,
            "--model",
            "fixture",
            "--reasoning-effort",
            "high",
        ])
        .output()?;
    assert!(output.status.success());
    let extra_chat = ai.session(&p.id, &extra.id);
    assert_eq!(
        extra_chat.status().await?.reasoning_effort.as_deref(),
        Some("high")
    );
    let switched = extra_chat
        .configure(ConfigPatch {
            model: Some(Some("other".into())),
            reasoning_effort: None,
        })
        .await?;
    assert_eq!(switched.reasoning_effort, None);
    let broken = projects.create_session(&p.id, None).await?;
    let path = root.join(format!(".ai/sessions/{}.jsonl", broken.id));
    fs::write(&path, b"not-json\n")?;
    assert_eq!(
        code(ai.session(&p.id, &broken.id).status().await.unwrap_err()),
        "transcript_error"
    );
    assert_eq!(fs::read(&path)?, b"not-json\n");
    let repair = projects.create_session(&p.id, None).await?;
    let path = root.join(format!(".ai/sessions/{}.jsonl", repair.id));
    let lost = uuid::Uuid::new_v4();
    let accepted = json!({"v":1,"ts":42,"type":"turn.accepted","seq":1,"turn_id":lost,"provider":"codex","text":"before crash"});
    fs::write(&path, format!("{accepted}\n{{\"incomplete\""))?;
    let repair_chat = ai.session(&p.id, &repair.id);
    let status = repair_chat.status().await?;
    assert_eq!(status.state, "interrupted");
    assert_eq!(status.last_seq, 2);
    assert!(repair_chat.events(0, 0).await?.finished(&lost));
    assert!(
        fs::read_dir(path.parent().unwrap())?
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "partial"))
    );
    let waiting = ai
        .session(&p.id, &sessions[1].0)
        .send("wait", SendOptions::default())
        .await?;
    host.stop().await;
    let service = common::service(&target).await?;
    let identity = service.local_device_info();
    let (controller, http) =
        pairing::controller_with_target(&dir.path().join("controller"), &identity).await?;
    let cid = controller.local_device_info();
    let peers = std::slice::from_ref(&cid.endpoint_id);
    let controller = Host::start(controller, &[]).await?;
    let remote = RuntimeClient::connect(cid.key_path.parent()).await?;
    let host = Host::start_with_ai(service, &[], peers, peers).await?;
    let local = RuntimeClient::connect(Some(&target)).await?;
    let stopped = local
        .ai(None)
        .session(&p.id, &sessions[1].0)
        .status()
        .await?;
    assert_eq!(stopped.last_turn_id, Some(waiting.turn_id));
    assert_eq!(stopped.state, "cancelled");
    pairing::pair(&cid, &identity).await?;
    let ai = remote
        .ai(Some(pairing::CODE))
        .expect_endpoint(&identity.endpoint_id);
    let chat = ai.session(&p.id, &sessions[0].0);
    let cursor = chat.status().await?.last_seq;
    assert!(!ai.models(Provider::Codex, false).await?.cached);
    assert_eq!(
        code(ai.models(Provider::ClaudeCode, false).await.unwrap_err()),
        "forbidden"
    );
    let config = chat
        .configure(ConfigPatch {
            model: None,
            reasoning_effort: Some(None),
        })
        .await?;
    assert_eq!(config.model.as_deref(), Some("fixture"));
    assert_eq!(config.reasoning_effort, None);
    let mut remote_feed = chat.subscribe(cursor).await?;
    let wrong = remote
        .ai(Some(pairing::CODE))
        .expect_endpoint(&cid.endpoint_id);
    assert_eq!(
        code(
            wrong
                .session(&p.id, &sessions[0].0)
                .subscribe(cursor)
                .await
                .err()
                .unwrap()
        ),
        "conflict"
    );
    let turn = chat.send("remote", SendOptions::default()).await?;
    assert_eq!(
        stream_body(&mut remote_feed, turn.turn_id, "turn.completed").await?,
        "continued"
    );
    assert_eq!(
        consume(&chat, turn.turn_id, cursor, "turn.completed").await?,
        "continued"
    );
    assert_eq!(
        code(
            ai.session(&p.id, &sessions[1].0)
                .send("remote", SendOptions::default())
                .await
                .unwrap_err()
        ),
        "forbidden"
    );
    host.stop().await;
    controller.stop().await;
    http.abort();
    Ok(())
}
