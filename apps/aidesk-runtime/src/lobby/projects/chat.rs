use super::*;
use crate::{AiStatus, AiStreamEvent, Provider, SendOptions};
use anyhow::Result;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use uuid::Uuid;

enum Action {
    Refresh,
    Send(String, SendOptions),
    Cancel(Uuid),
}
pub(super) struct View {
    pub id: String,
    project: String,
    cursor: u64,
    provider: Provider,
    prompt: String,
    history: String,
    status: Option<AiStatus>,
    pending: Option<oneshot::Receiver<Result<bool>>>,
    error: Option<String>,
    stream: Option<mpsc::Receiver<Result<AiStreamEvent>>>,
    retry: Option<(String, SendOptions)>,
}
impl View {
    pub fn new(project: &str, id: &str) -> Self {
        Self {
            cursor: 0,
            id: id.to_owned(),
            project: project.to_owned(),
            provider: Provider::Codex,
            prompt: String::new(),
            history: String::new(),
            status: None,
            pending: None,
            error: None,
            stream: None,
            retry: None,
        }
    }

    fn apply(&mut self, update: AiStreamEvent) {
        match update {
            AiStreamEvent::Status(status) => {
                if let Some(provider) = status.provider {
                    self.provider = provider
                }
                self.status = Some(status);
            }
            AiStreamEvent::Event(e) => {
                self.cursor = e.seq;
                match e.kind.as_str() {
                    "turn.accepted" => self
                        .history
                        .push_str(&format!("\n你 · {}\n\n", e.text.unwrap_or_default())),
                    "assistant.delta" => {
                        self.history.push_str(e.text.as_deref().unwrap_or_default())
                    }
                    "tool.started" => self
                        .history
                        .push_str(&format!("\n[{}]\n", e.tool.unwrap_or_default())),
                    "turn.failed" | "turn.cancelled" | "turn.interrupted" => self
                        .history
                        .push_str(&format!("\n[{}]\n", e.error_code.unwrap_or(e.kind))),
                    "turn.completed" => self.history.push('\n'),
                    _ => {}
                }
            }
        }
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        runtime: &Handle,
        client: &RuntimeClient,
        target: Option<(String, String)>,
    ) {
        if let Some(mut rx) = self.pending.take() {
            match rx.try_recv() {
                Ok(Ok(true)) => {
                    self.prompt.clear();
                    self.retry = None;
                }
                Ok(Ok(false)) => {}
                Ok(Err(err)) => self.error = Some(err.to_string()),
                Err(oneshot::error::TryRecvError::Empty) => self.pending = Some(rx),
                Err(_) => self.error = Some("连接中断，请刷新".into()),
            }
        }
        for _ in 0..256 {
            let Some(stream) = self.stream.as_mut() else {
                break;
            };
            match stream.try_recv() {
                Ok(Ok(event)) => self.apply(event),
                Ok(Err(err)) => {
                    self.error = Some(err.to_string());
                    self.status = None;
                    break;
                }
                Err(_) => break,
            }
        }
        if self.stream.as_ref().is_some_and(|s| !s.is_empty()) {
            ui.ctx().request_repaint();
        }
        let active = self.status.as_ref().and_then(|s| s.active_turn_id);
        let bound = self.status.as_ref().and_then(|s| s.provider).is_some();
        let mut action = None;
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!bound && self.pending.is_none(), |ui| {
                ui.selectable_value(&mut self.provider, Provider::Codex, "Codex");
                ui.selectable_value(&mut self.provider, Provider::ClaudeCode, "Claude Code");
            });
            if let Some(id) = active {
                ui.spinner();
                if ui.button("停止生成").clicked() {
                    action = Some(Action::Cancel(id));
                }
            }
            if ui.button("刷新对话").clicked() {
                action = Some(Action::Refresh);
            }
        });
        egui::ScrollArea::vertical()
            .id_salt(("ai-log", &self.id))
            .max_height(220.)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                ui.label(&self.history);
            });
        if let Some(e) = &self.error {
            ui.label(e);
        }
        let can_send = active.is_none() && self.status.is_some() && self.pending.is_none();
        ui.add_enabled_ui(can_send, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut self.prompt)
                    .hint_text("输入问题")
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if ui
                .add_enabled(!self.prompt.trim().is_empty(), egui::Button::new("发送"))
                .clicked()
            {
                let opts = self
                    .retry
                    .as_ref()
                    .filter(|(t, o)| *t == self.prompt && o.provider == Some(self.provider))
                    .map(|(_, o)| o.clone())
                    .unwrap_or_else(|| SendOptions::new(self.provider));
                self.retry = Some((self.prompt.clone(), opts.clone()));
                action = Some(Action::Send(self.prompt.clone(), opts));
            }
        });
        if self.stream.is_none() || matches!(action, Some(Action::Refresh)) {
            self.error = None;
            let (tx, rx) = mpsc::channel(128);
            self.stream = Some(rx);
            let client = client.clone();
            let project = self.project.clone();
            let id = self.id.clone();
            let cursor = self.cursor;
            let target = target.clone();
            let ctx = ui.ctx().clone();
            runtime.spawn(async move {
                let listen = async {
                    let ai = match &target {
                        Some((code, endpoint)) => client.ai(Some(code)).expect_endpoint(endpoint),
                        None => client.ai(None),
                    };
                    let mut feed = ai.session(&project, &id).subscribe(cursor).await?;
                    loop {
                        let update = feed.next().await?;
                        if tx.send(Ok(update)).await.is_err() {
                            return Ok::<(), anyhow::Error>(());
                        }
                        ctx.request_repaint();
                    }
                };
                tokio::select! {
                    _=tx.closed()=>{},
                    result=listen=>if let Err(e)=result{
                        let _=tx.send(Err(e)).await;
                        ctx.request_repaint();
                    }
                }
            });
            return;
        }
        if let Some(action) = action {
            self.error = None;
            let (tx, rx) = oneshot::channel();
            self.pending = Some(rx);
            let client = client.clone();
            let project = self.project.clone();
            let id = self.id.clone();
            let ctx = ui.ctx().clone();
            runtime.spawn(async move {
                let result = async {
                    let ai = match &target {
                        Some((code, endpoint)) => client.ai(Some(code)).expect_endpoint(endpoint),
                        None => client.ai(None),
                    };
                    let chat = ai.session(&project, &id);
                    let mut sent = false;
                    match action {
                        Action::Send(text, opts) => {
                            chat.send(&text, opts).await?;
                            sent = true;
                        }
                        Action::Cancel(turn) => {
                            chat.cancel(&turn).await?;
                        }
                        Action::Refresh => {}
                    }
                    Ok(sent)
                }
                .await;
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        }
    }
}
