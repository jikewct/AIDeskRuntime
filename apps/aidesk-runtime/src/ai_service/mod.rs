mod claude_code;
mod codex;
mod process;
mod provider;
mod transcript;

use crate::{
    AiEvent, EventPage, Provider,
    project_service::{ProjectService, SessionContext, SessionLease},
    runtime_api::ApiError,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    fs::File,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio_util::sync::CancellationToken;
use transcript::Journal;
use uuid::Uuid;
type Result<T> = std::result::Result<T, ApiError>;

pub(crate) fn error(code: &str) -> ApiError {
    let (code, msg) = match code {
        "busy" => ("busy", "Another turn is running or the Host is busy"),
        "conflict" => ("conflict", "Turn ID already used with different input"),
        "forbidden" => (
            "forbidden",
            "Remote AI access or isolated provider is not configured",
        ),
        "invalid_params" => ("invalid_params", "Invalid AI parameters"),
        "provider_mismatch" => (
            "provider_mismatch",
            "Create a new session to change providers",
        ),
        "provider_unavailable" => ("provider_unavailable", "Provider executable is unavailable"),
        "provider_auth_required" => ("provider_auth_required", "Sign in on the target device"),
        "resume_unavailable" => ("resume_unavailable", "Native session cannot be resumed"),
        "transcript_error" => ("transcript_error", "Cannot read or write this transcript"),
        "approval_required" => ("approval_required", "Tool approval is required"),
        "not_found" => ("not_found", "Turn not found"),
        "unsupported_version" => ("unsupported_version", "Unsupported AI protocol"),
        _ => ("provider_error", "AI provider failed"),
    };
    ApiError::new(code, msg)
}
fn invalid() -> ApiError {
    error("invalid_params")
}
fn failed() -> ApiError {
    error("provider_error")
}
fn busy() -> ApiError {
    error("busy")
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub(crate) enum Operation {
    #[serde(rename = "ai.providers")]
    Providers {},
    #[serde(rename = "ai.send")]
    Send {
        project_id: String,
        session_id: String,
        turn_id: Uuid,
        text: String,
        provider: Option<Provider>,
        model: Option<String>,
    },
    #[serde(rename = "ai.events")]
    Events {
        project_id: String,
        session_id: String,
        #[serde(default)]
        after_seq: u64,
        #[serde(default)]
        wait_ms: u64,
        #[serde(default = "page_size")]
        limit: usize,
    },
    #[serde(rename = "ai.status")]
    Status {
        project_id: String,
        session_id: String,
    },
    #[serde(rename = "ai.cancel")]
    Cancel {
        project_id: String,
        session_id: String,
        turn_id: Uuid,
    },
}
fn page_size() -> usize {
    100
}
impl Operation {
    fn ids(&self) -> (&str, &str) {
        match self {
            Self::Send {
                project_id,
                session_id,
                ..
            }
            | Self::Events {
                project_id,
                session_id,
                ..
            }
            | Self::Status {
                project_id,
                session_id,
            }
            | Self::Cancel {
                project_id,
                session_id,
                ..
            } => (project_id, session_id),
            Self::Providers {} => unreachable!(),
        }
    }
}
#[derive(Default)]
struct State {
    journal: Journal,
    active: Option<(Uuid, CancellationToken)>,
}
struct Slot {
    state: Mutex<State>,
    changed: watch::Sender<()>,
}
pub(crate) struct AIService {
    projects: Arc<ProjectService>,
    slots: Mutex<HashMap<String, Arc<Slot>>>,
    permits: Arc<Semaphore>,
    shutdown: CancellationToken,
}
const CONCURRENCY: u32 = 4;
impl AIService {
    pub fn new(projects: Arc<ProjectService>) -> Self {
        Self {
            projects,
            slots: Default::default(),
            permits: Arc::new(Semaphore::new(CONCURRENCY as usize)),
            shutdown: CancellationToken::new(),
        }
    }
    pub fn stop(&self) {
        self.shutdown.cancel();
    }
    pub async fn drain(&self) {
        self.stop();
        let _all = self.permits.acquire_many(CONCURRENCY).await;
    }
    pub async fn execute(self: &Arc<Self>, op: Operation, remote: bool) -> Result<Value> {
        if self.shutdown.is_cancelled() {
            return Err(busy());
        }
        if matches!(op, Operation::Providers {}) {
            return Ok(json!(provider::providers(remote).await));
        }
        let wait = match &op {
            Operation::Events { wait_ms, limit, .. }
                if *wait_ms > 5000 || !(1..=500).contains(limit) =>
            {
                return Err(invalid());
            }
            Operation::Events { wait_ms, .. } => *wait_ms,
            _ => 0,
        };
        let service = self.clone();
        let (value, receiver) = tokio::task::spawn_blocking(move || {
            service
                .handle(&op, remote, wait > 0)
                .map(|(v, r)| (v, r.map(|r| (r, op))))
        })
        .await
        .map_err(|_| failed())??;
        if let Some((mut rx, op)) = receiver {
            tokio::select! {
                _=rx.changed()=>{},
                _=tokio::time::sleep(Duration::from_millis(wait))=>{},
                _=self.shutdown.cancelled()=>return Err(busy())
            }
            let service = self.clone();
            return tokio::task::spawn_blocking(move || {
                service.handle(&op, remote, false).map(|v| v.0)
            })
            .await
            .map_err(|_| failed())?;
        }
        Ok(value)
    }
    fn handle(
        self: &Arc<Self>,
        op: &Operation,
        remote: bool,
        wait: bool,
    ) -> Result<(Value, Option<watch::Receiver<()>>)> {
        let (p, s) = op.ids();
        // Reject hidden or unrelated IDs before allocating session state.
        self.projects.context(p, s)?;
        let slot = self
            .slots
            .lock()
            .map_err(|_| failed())?
            .entry(s.to_owned())
            .or_insert_with(|| {
                Arc::new(Slot {
                    state: Default::default(),
                    changed: watch::channel(()).0,
                })
            })
            .clone();
        let mut state = slot.state.lock().map_err(|_| failed())?;
        let ctx = self.projects.context(p, s)?;
        let bound = ctx
            .provider
            .as_deref()
            .map(|v| match v {
                "codex" => Ok(Provider::Codex),
                "claude_code" => Ok(Provider::ClaudeCode),
                _ => Err(error("provider_mismatch")),
            })
            .transpose()?;
        let mut file = transcript::open(
            &ctx,
            s,
            &self.projects,
            matches!(op, Operation::Send { .. }),
        )?;
        if let Some(f) = &mut file {
            let active = state.active.is_some();
            state.journal.load(f, &ctx.root, s, active)?;
            if !active && state.journal.unfinished() {
                let id = state.journal.last.unwrap();
                let e = event(&state.journal, id, "turn.interrupted");
                state.journal.append(
                    &mut transcript::open(&ctx, s, &self.projects, true)?.ok_or_else(failed)?,
                    e,
                )?;
                self.projects.touch_session(s)?;
            }
        } else if state.journal.seq() != 0 {
            return Err(error("transcript_error"));
        }
        let j = &state.journal;
        let current = |id: Uuid| -> Result<String> {
            if let Some((active, cancel)) = &state.active
                && *active == id
                && cancel.is_cancelled()
            {
                return Ok("cancelling".into());
            }
            j.state(id)
                .map(str::to_owned)
                .ok_or_else(|| error("not_found"))
        };
        let mut rx = None;
        let value = match op {
            Operation::Providers {} => unreachable!(),
            Operation::Status { .. } => {
                json!({"provider":bound,"active_turn_id":state.active.as_ref().map(|a|a.0),"last_turn_id":j.last,
                "state":j.last.map(current).transpose()?.unwrap_or_else(||"idle".into()),"last_seq":j.seq(),"error_code":j.failure})
            }
            Operation::Events {
                after_seq, limit, ..
            } => {
                let page = if let Some(f) = &mut file {
                    j.page(f, *after_seq, *limit)?
                } else {
                    EventPage {
                        events: vec![],
                        next_seq: *after_seq,
                        has_more: false,
                    }
                };
                if wait && page.events.is_empty() {
                    rx = Some(slot.changed.subscribe());
                }
                json!(page)
            }
            Operation::Cancel { turn_id, .. } => {
                if let Some((id, cancel)) = &state.active
                    && id == turn_id
                {
                    cancel.cancel();
                }
                json!({"turn_id":turn_id,"provider":bound,"state":current(*turn_id)?})
            }
            Operation::Send {
                text,
                turn_id,
                provider,
                model,
                ..
            } => {
                if text.trim().is_empty()
                    || turn_id.is_nil()
                    || model.as_ref().is_some_and(|m| {
                        m.is_empty()
                            || m.len() > 128
                            || m.starts_with('-')
                            || !m
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"._-:/".contains(&b))
                    })
                {
                    return Err(invalid());
                }
                let mut file = file.ok_or_else(failed)?;
                if let Some(old) = j.accepted(&mut file, *turn_id)? {
                    if old.text.as_ref() != Some(text)
                        || old.model != *model
                        || provider.is_some() && old.provider != *provider
                    {
                        return Err(error("conflict"));
                    }
                    return Ok((
                        json!({"turn_id":turn_id,"provider":old.provider,"state":current(*turn_id)?}),
                        None,
                    ));
                }
                if state.active.is_some() || self.shutdown.is_cancelled() {
                    return Err(busy());
                }
                let kind = provider.or(bound).ok_or_else(invalid)?;
                if bound.is_some_and(|v| v != kind) {
                    return Err(error("provider_mismatch"));
                }
                if j.started && ctx.resume.is_none() {
                    return Err(error("resume_unavailable"));
                }
                let executable = provider::resolve(kind, remote)?;
                let permit = self
                    .permits
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| busy())?;
                let lease = self.projects.acquire_session(p, s, kind.name())?;
                let mut accepted = event(j, *turn_id, "turn.accepted");
                accepted.text = Some(text.clone());
                accepted.provider = Some(kind);
                accepted.model = model.clone();
                state.journal.append(&mut file, accepted)?;
                let cancel = self.shutdown.child_token();
                state.active = Some((*turn_id, cancel.clone()));
                slot.changed.send_replace(());
                let task = Task {
                    slot: slot.clone(),
                    file,
                    lease: Arc::new(lease),
                    id: *turn_id,
                    session: s.into(),
                    projects: self.projects.clone(),
                    _permit: permit,
                };
                let input = provider::Input {
                    ctx,
                    kind,
                    executable,
                    text: text.clone(),
                    model: model.clone(),
                    cancel,
                };
                tokio::spawn(task.run(input));
                json!({"turn_id":turn_id,"provider":kind,"state":"starting"})
            }
        };
        Ok((value, rx))
    }
}
fn event(j: &Journal, id: Uuid, kind: &str) -> AiEvent {
    AiEvent {
        v: 1,
        seq: j.seq() + 1,
        ts: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        turn_id: id,
        kind: kind.into(),
        text: None,
        provider: None,
        model: None,
        error_code: None,
        tool: None,
        usage: None,
    }
}

struct Task {
    slot: Arc<Slot>,
    file: File,
    lease: Arc<SessionLease>,
    id: Uuid,
    session: String,
    projects: Arc<ProjectService>,
    _permit: OwnedSemaphorePermit,
}
impl Task {
    async fn run(self, input: provider::Input) {
        let (tx, mut rx) = tokio::sync::mpsc::channel(32);
        let lease = self.lease.clone();
        let cancel = input.cancel.clone();
        let worker = tokio::spawn(async move { provider::run(input, lease, tx).await });
        let mut task = self;
        let mut failure = None;
        let mut queued = None;
        loop {
            let mut update = match queued.take() {
                Some(next) => next,
                None => match rx.recv().await {
                    Some(next) => next,
                    None => break,
                },
            };
            // Coalesce adjacent text fragments for at most 24ms. Never merge
            // across tool boundaries or delay the first lifecycle event.
            if let Some(text) = &mut update.text {
                let deadline = tokio::time::Instant::now() + Duration::from_millis(24);
                while text.len() < 16384 {
                    let Ok(Some(next)) = tokio::time::timeout_at(deadline, rx.recv()).await else {
                        break;
                    };
                    if let Some(fragment) = &next.text {
                        text.push_str(fragment);
                    } else {
                        queued = Some(next);
                        break;
                    }
                }
            }
            let Ok((t, r)) = tokio::task::spawn_blocking(move || {
                let r = task.record(update);
                (task, r)
            })
            .await
            else {
                return;
            };
            task = t;
            if let Err(e) = r {
                failure = Some(e);
                cancel.cancel();
                break;
            }
        }
        drop(rx);
        let outcome = worker.await.unwrap_or_else(|_| Err(failed()));
        let _ = tokio::task::spawn_blocking(move || task.finish(outcome, failure)).await;
    }
    fn record(&mut self, update: provider::Update) -> Result<()> {
        let mut state = self.slot.state.lock().map_err(|_| failed())?;
        let mut e = event(&state.journal, self.id, update.kind);
        e.text = update.text;
        e.tool = update.tool;
        e.model = update.model;
        state.journal.append(&mut self.file, e)?;
        self.slot.changed.send_replace(());
        Ok(())
    }
    fn finish(mut self, outcome: Result<Option<crate::TokenUsage>>, failure: Option<ApiError>) {
        let Ok(mut state) = self.slot.state.lock() else {
            return;
        };
        let cancelled = state.active.take().is_some_and(|a| a.1.is_cancelled());
        let (usage, err) = match outcome {
            Ok(u) => (u, None),
            Err(e) => (None, Some(e)),
        };
        let err = failure.or(if cancelled { None } else { err });
        let kind = if err.is_some() {
            "turn.failed"
        } else if cancelled {
            "turn.cancelled"
        } else {
            "turn.completed"
        };
        let mut e = event(&state.journal, self.id, kind);
        e.usage = usage;
        e.error_code = err.map(|e| e.code.to_owned());
        if state.journal.append(&mut self.file, e).is_ok() {
            let _ = self.projects.touch_session(&self.session);
        }
        drop(self.lease);
        self.slot.changed.send_replace(());
    }
}
