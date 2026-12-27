use super::*;
use crate::ProviderInfo;
use futures_util::StreamExt;
use std::{
    env,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::AsyncWriteExt,
    process::{ChildStdin, ChildStdout},
    sync::mpsc::Sender,
    time::timeout,
};
use tokio_util::codec::{FramedRead, LinesCodec};

pub(super) struct Input {
    pub pool: Arc<codex_pool::Pool>,
    pub remote: Peer,
    pub kind: Provider,
    pub executable: PathBuf,
    pub ctx: SessionContext,
    pub text: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub cancel: CancellationToken,
}
pub(super) struct Update {
    pub kind: &'static str,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub text: Option<String>,
    pub tool: Option<String>,
}

fn executable(path: &Path) -> bool {
    if !path.is_absolute() || !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !path
            .metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
        {
            return false;
        }
    }
    #[cfg(windows)]
    if !path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return false;
    }
    true
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Access {
    Local,
    Isolated,
    Account,
}

impl Access {
    fn permits_local(self, kind: Provider) -> bool {
        self == Self::Local || (self == Self::Account && kind == Provider::Codex)
    }
}

#[test]
fn account_access_only_relaxes_codex() {
    assert!(Access::Account.permits_local(Provider::Codex));
    assert!(!Access::Account.permits_local(Provider::ClaudeCode));
    for kind in [Provider::Codex, Provider::ClaudeCode] {
        assert!(!Access::Isolated.permits_local(kind));
        assert!(Access::Local.permits_local(kind));
    }
}

pub(super) fn resolve(kind: Provider, access: Access) -> Result<PathBuf> {
    let name = match kind {
        Provider::Codex => "codex",
        Provider::ClaudeCode => "claude",
    };
    let unavailable = || error("provider_unavailable");
    let configured = |raw: std::ffi::OsString| {
        let path = PathBuf::from(raw);
        executable(&path).then_some(path).ok_or_else(unavailable)
    };
    let name_upper = name.to_uppercase();
    if access != Access::Local {
        // Never silently bypass a configured launcher, even if its path is invalid.
        if let Some(raw) = env::var_os(format!("AIDESK_REMOTE_{name_upper}_BIN")) {
            return configured(raw);
        }
    }
    if !access.permits_local(kind) {
        return Err(error("forbidden"));
    }
    if let Some(raw) = env::var_os(format!("AIDESK_{name_upper}_BIN")) {
        return configured(raw);
    }
    for dir in
        env::split_paths(&env::var_os("PATH").unwrap_or_default()).filter(|p| p.is_absolute())
    {
        let path = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
        if executable(&path) {
            return Ok(path);
        }
        #[cfg(windows)]
        if kind == Provider::ClaudeCode {
            let arch = if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                "x64"
            };
            for base in [
                "node_modules/@anthropic-ai/claude-code/node_modules",
                "node_modules",
            ] {
                let native = dir
                    .join(base)
                    .join(format!("@anthropic-ai/claude-code-win32-{arch}/claude.exe"));
                if executable(&native) {
                    return Ok(native);
                }
            }
        }
        #[cfg(windows)]
        if kind == Provider::Codex {
            let (arch, package) = if cfg!(target_arch = "aarch64") {
                ("aarch64", "arm64")
            } else {
                ("x86_64", "x64")
            };
            for base in ["node_modules/@openai/codex/node_modules", "node_modules"] {
                let native=dir.join(format!("{base}/@openai/codex-win32-{package}/vendor/{arch}-pc-windows-msvc/bin/codex.exe"));
                if executable(&native) {
                    return Ok(native);
                }
            }
        }
    }
    Err(unavailable())
}
async fn probe(provider: Provider, access: Access) -> ProviderInfo {
    let path = resolve(provider, access).ok();
    let mut info = ProviderInfo {
        provider,
        installed: path.is_some(),
        version: None,
        auth_state: "unknown".into(),
        capabilities: vec![],
    };
    if let Some(path) = path {
        let mut cmd = process::command(&path);
        cmd.arg("--version").stdin(Stdio::null());
        if let Ok(mut child) = cmd.spawn()
            && let Ok(_group) = process::Group::attach(&child)
        {
            let probe = async {
                use tokio::io::AsyncReadExt;
                let mut out = String::new();
                child
                    .stdout
                    .take()?
                    .take(1024)
                    .read_to_string(&mut out)
                    .await
                    .ok()?;
                if !child.wait().await.ok()?.success() {
                    return None;
                }
                let line = out.lines().next()?;
                line.split_whitespace()
                    .find(|s| s.starts_with(|c: char| c.is_ascii_digit()) && s.len() < 64)
                    .map(str::to_owned)
            };
            info.version = timeout(Duration::from_secs(5), probe).await.ok().flatten();
            if info.version.is_some() {
                info.capabilities = vec![
                    "stream".into(),
                    "resume".into(),
                    "cancel".into(),
                    "models".into(),
                ];
                if provider == Provider::Codex || claude_code::efforts(&path).await.is_some() {
                    info.capabilities.push("reasoning_effort".into());
                }
            }
        }
    }
    info
}
pub(super) async fn providers(access: Access) -> Vec<ProviderInfo> {
    let (a, b) = tokio::join!(
        probe(Provider::Codex, access),
        probe(Provider::ClaudeCode, access)
    );
    vec![a, b]
}

pub(super) struct Stream {
    pub usage: Option<crate::TokenUsage>,
    pub lease: Arc<SessionLease>,
    tx: Sender<Update>,
}
pub(super) struct Wire {
    pub stdin: Option<ChildStdin>,
    lines: FramedRead<ChildStdout, LinesCodec>,
}
impl Wire {
    pub fn new(child: &mut tokio::process::Child) -> Result<Self> {
        Ok(Self {
            stdin: child.stdin.take(),
            lines: FramedRead::new(
                child.stdout.take().ok_or_else(failed)?,
                LinesCodec::new_with_max_length(4 * 1024 * 1024),
            ),
        })
    }
    pub async fn next(&mut self) -> Result<Value> {
        let line = self
            .lines
            .next()
            .await
            .ok_or_else(failed)?
            .map_err(|_| failed())?;
        serde_json::from_str(&line).map_err(|_| failed())
    }
    pub async fn write(&mut self, frame: Value) -> Result<()> {
        let mut bytes = frame.to_string().into_bytes();
        bytes.push(b'\n');
        self.stdin
            .as_mut()
            .ok_or_else(failed)?
            .write_all(&bytes)
            .await
            .map_err(|_| failed())
    }
}
impl Stream {
    pub async fn started(&self, model: &Value, effort: &Value) -> Result<()> {
        self.tx
            .send(Update {
                kind: "turn.started",
                text: None,
                tool: None,
                model: model.as_str().map(str::to_owned),
                reasoning_effort: effort.as_str().map(str::to_owned),
            })
            .await
            .map_err(|_| failed())
    }
    pub async fn bind(&self, id: &str) -> Result<()> {
        if id.is_empty()
            || id.len() > 256
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err(failed());
        }
        let lease = self.lease.clone();
        let id = id.to_string();
        tokio::task::spawn_blocking(move || lease.bind(&id))
            .await
            .map_err(|_| failed())?
    }
    pub async fn emit(
        &self,
        kind: &'static str,
        text: Option<&str>,
        tool: Option<&str>,
    ) -> Result<()> {
        self.tx
            .send(Update {
                kind,
                text: text.map(str::to_owned),
                tool: tool.map(str::to_owned),
                reasoning_effort: None,
                model: None,
            })
            .await
            .map_err(|_| failed())
    }
    pub async fn delta(&self, mut text: &str) -> Result<()> {
        while !text.is_empty() {
            let n = text.floor_char_boundary(16384.min(text.len()));
            self.emit("assistant.delta", Some(&text[..n]), None).await?;
            text = &text[n..];
        }
        Ok(())
    }
}

pub(super) fn map_error(value: &Value, resume: bool) -> ApiError {
    let msg = value.to_string().to_lowercase();
    if [
        "unauthorized",
        "not logged in",
        "authentication",
        "login required",
        "invalid api key",
        "401",
    ]
    .iter()
    .any(|s| msg.contains(s))
    {
        error("provider_auth_required")
    } else if resume {
        error("resume_unavailable")
    } else {
        failed()
    }
}

pub async fn run(
    input: Input,
    lease: Arc<SessionLease>,
    tx: Sender<Update>,
) -> Result<Option<crate::TokenUsage>> {
    if input.cancel.is_cancelled() {
        return Ok(None);
    }
    let mut stream = Stream {
        usage: None,
        lease,
        tx,
    };
    if input.kind == Provider::Codex {
        codex::run(&input, &mut stream).await?;
        return Ok(stream.usage);
    }
    let mut cmd = process::command(&input.executable);
    cmd.current_dir(&input.ctx.root);
    let id = claude_code::configure(&input, &mut cmd)?;
    let mut child = cmd.spawn().map_err(|_| error("provider_unavailable"))?;
    let group = process::Group::attach(&child)?;
    let mut wire = Wire::new(&mut child)?;
    let result = tokio::select! {
        _=input.cancel.cancelled()=>Ok(()),
        result=claude_code::run(&input,&mut stream,&mut wire,&id)=>result,
        _=tokio::time::sleep(Duration::from_secs(1800))=>Err(failed()),
    };
    drop(wire);
    let usage = stream.usage.take();
    drop(stream);
    let mut result = result;
    if input.kind == Provider::ClaudeCode && !input.cancel.is_cancelled() && result.is_ok() {
        match timeout(Duration::from_secs(5), child.wait()).await {
            Ok(Ok(status)) if status.success() => {}
            _ => result = Err(failed()),
        }
    }
    drop(group);
    let _ = child.kill().await;
    result.map(|_| usage)
}
