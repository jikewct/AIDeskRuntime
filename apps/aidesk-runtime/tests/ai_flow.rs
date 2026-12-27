mod common;
#[path = "common/pair.rs"]
mod pairing;
use aidesk_runtime::{Chat, Host, Provider, RemoteError, RuntimeClient, SendOptions};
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
    ensure!(std::path::Path::new(".ai/sessions").is_dir());
    ensure!(receive()?["method"] == "initialize");
    send(json!({"id":1,"result":{}}));
    ensure!(receive()?["method"] == "initialized");
    let start = receive()?;
    ensure!(start["params"]["sandbox"] == "read-only");
    let resume = start["method"] == "thread/resume";
    if resume {
        ensure!(start["params"]["threadId"] == "native")
    }
    send(json!({"id":2,"result":{"thread":{"id":"native"},"model":"fixture"}}));
    let turn = receive()?;
    ensure!(turn["method"] == "turn/start");
    let text = turn["params"]["input"][0]["text"].as_str().unwrap();
    send(json!({"id":3,"result":{"turn":{"id":"turn"}}}));
    if text == "wait" {
        ensure!(receive()?["method"] == "turn/interrupt");
        fs::write("interrupted", "ok")?;
    } else {
        send(
            json!({"method":"item/agentMessage/delta","params":{"threadId":"native","turnId":"turn","itemId":"one","delta":if resume{"continued"}else{"first"}}}),
        );
    }
    send(
        json!({"method":"turn/completed","params":{"threadId":"native","turn":{"id":"turn","status":"completed"}}}),
    );
    Ok(())
}
fn fake_claude(args: &[String]) -> Result<()> {
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text)?;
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
    let mut sessions = Vec::new();
    for kind in [Provider::Codex, Provider::ClaudeCode] {
        let s = projects.create_session(&p.id, None).await?;
        let chat = ai.session(&p.id, &s.id);
        assert_eq!(chat.status().await?.state, "idle");
        let opts = SendOptions::new(kind);
        let first = chat.send("hello", opts.clone()).await?;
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
    for (id, kind) in &sessions {
        let chat = ai.session(&p.id, id);
        let cursor = chat.status().await?.last_seq;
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
    let projects = client.projects(None);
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
    let turn = chat.send("remote", SendOptions::default()).await?;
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
