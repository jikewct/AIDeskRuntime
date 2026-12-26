use super::RemoteService;
use crate::SessionPhase;
use aidesk_rc::embedded::EndpointId;
use anyhow::{Result, ensure};
use std::{
    collections::HashSet,
    ffi::OsString,
    io::{BufRead, BufReader},
    net::SocketAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

#[derive(Default)]
pub struct ViewOptions {
    pub view_only: bool,
    pub addr: Vec<SocketAddr>,
    pub no_public: bool,
    pub display: Option<String>,
    pub fps: Option<u8>,
    pub mbps: Option<f64>,
    pub seconds: Option<u64>,
    /// Absolute path to the desktop build. Defaults to aidesk-runtime next to the caller.
    pub executable: Option<PathBuf>,
}

impl ViewOptions {
    #[doc(hidden)]
    pub fn arguments(self, endpoint_id: &str, name: &str, key: &Path) -> Vec<OsString> {
        let mut args: Vec<OsString> = vec![
            endpoint_id.into(),
            "--key".into(),
            key.as_os_str().to_owned(),
            format!("--name={name}").into(),
        ];
        for addr in self.addr {
            args.extend(["--addr".into(), addr.to_string().into()]);
        }
        for (enabled, flag) in [
            (self.view_only, "--view-only"),
            (self.no_public, "--no-public"),
        ] {
            if enabled {
                args.push(flag.into());
            }
        }
        for (flag, value) in [
            ("--display", self.display),
            ("--fps", self.fps.map(|v| v.to_string())),
            ("--mbps", self.mbps.map(|v| v.to_string())),
            ("--seconds", self.seconds.map(|v| v.to_string())),
        ] {
            if let Some(value) = value {
                args.extend([flag.into(), value.into()]);
            }
        }

        args
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SessionEvent {
    pub local_id: u64,
    pub target: EndpointId,
    pub phase: SessionPhase,
}

pub struct SessionHandle {
    pub local_id: u64,
    pub target: EndpointId,
    close: mpsc::SyncSender<()>,
    events: UnboundedReceiver<SessionEvent>,
}

impl SessionHandle {
    /// Request shutdown. Wait for the terminal event to observe cleanup.
    pub fn close(&self) {
        let _ = self.close.try_send(());
    }
    /// Dispatch on the caller's task, never on the viewer or Host thread.
    pub async fn on_session_event(&mut self, mut notify: impl FnMut(SessionEvent)) {
        while let Some(event) = self.next_event().await {
            notify(event);
        }
    }

    pub async fn next_event(&mut self) -> Option<SessionEvent> {
        self.events.recv().await
    }
}

static ACTIVE: LazyLock<Mutex<HashSet<EndpointId>>> = LazyLock::new(Default::default);
struct Reservation(EndpointId);
impl Drop for Reservation {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().remove(&self.0);
    }
}

impl RemoteService<'_> {
    pub async fn open_view(
        &self,
        device_code: &str,
        mut options: ViewOptions,
    ) -> Result<SessionHandle> {
        ensure!(
            options.mbps.is_none_or(|v| v.is_finite() && v > 0.0),
            "invalid bitrate"
        );
        let exe = match options.executable.take() {
            Some(path) => path,
            None => std::env::current_exe()?
                .with_file_name(format!("aidesk-runtime{}", std::env::consts::EXE_SUFFIX)),
        };
        ensure!(exe.is_absolute(), "viewer executable must be absolute");
        let device = self.resolve(device_code).await?;
        let target = device.endpoint_id.parse()?;
        let mut command = Command::new(exe);
        command
            .args(["__rc-view", "--managed"])
            .args(options.arguments(
                &device.endpoint_id,
                &device.name,
                &self.client.identity().key_path,
            ));
        launch(target, command)
    }
}

fn launch(target: EndpointId, mut command: Command) -> Result<SessionHandle> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    ensure!(
        ACTIVE.lock().unwrap().insert(target),
        "viewer already active for target"
    );
    let reservation = Reservation(target);
    let local_id = NEXT.fetch_add(1, Ordering::Relaxed);
    let (close, cancel) = mpsc::sync_channel(1);
    let (tx, events) = unbounded_channel();
    let event = move |phase| SessionEvent {
        local_id,
        target,
        phase,
    };
    thread::Builder::new()
        .name("viewer-owner".into())
        .spawn(move || {
            use SessionPhase::*;
            let _ = tx.send(event(Connecting));
            let progress = tx.clone();
            let result = supervise(&mut command, cancel, move |phase| {
                let _ = progress.send(event(phase));
            });
            drop(reservation);
            let _ = tx.send(event(result.unwrap_or(Failed)));
        })?;
    Ok(SessionHandle {
        local_id,
        target,
        close,
        events,
    })
}

fn supervise(
    command: &mut Command,
    cancel: mpsc::Receiver<()>,
    report: impl Fn(SessionPhase) + Send + 'static,
) -> Result<SessionPhase> {
    use SessionPhase::*;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let reader = thread::Builder::new()
        .name("viewer-status".into())
        .spawn(move || {
            let mut previous = Connecting;
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let phase = match line.as_str() {
                    "@status connecting" => Connecting,
                    "@status waiting" => Waiting,
                    "@status connected" | "@status resumed" => Connected,
                    "@status paused" => Paused,
                    _ => continue,
                };
                if phase != previous {
                    report(phase);
                    previous = phase;
                }
            }
        });
    let result = (|| -> Result<SessionPhase> {
        let reader = reader?;
        let mut closing = None;
        loop {
            if let Some(status) = child.try_wait()? {
                reader
                    .join()
                    .map_err(|_| anyhow::anyhow!("viewer status thread failed"))?;
                return Ok(if closing.is_some() {
                    Cancelled
                } else if status.success() {
                    Closed
                } else {
                    Failed
                });
            }
            let tick = Duration::from_millis(40);
            if let Some(start) = closing {
                if Instant::now().duration_since(start) > Duration::from_secs(4) {
                    let _ = child.kill();
                }
                thread::sleep(tick);
            } else if !matches!(
                cancel.recv_timeout(tick),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                drop(child.stdin.take());
                closing = Some(Instant::now());
            }
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        child.wait()?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // A child reporting a window close still owns its resources until it exits.
    #[test]
    fn viewer_fixture() {
        if std::env::var_os("AIDESK_TEST_VIEWER_CHILD").is_some() {
            println!(
                "\n@status connecting\n@status waiting\n@status connected\n@status paused\n@status resumed\n@status closed"
            );
            std::fs::File::create_new("closed").unwrap();
        }
    }

    #[tokio::test]
    async fn events_are_scoped_and_close_follows_cleanup() -> Result<()> {
        use SessionPhase::*;
        let dir = tempfile::tempdir()?;
        let marker = dir.path().join("closed");
        let mut command = Command::new(std::env::current_exe()?);
        command
            .args(["--nocapture", "viewer_fixture"])
            .current_dir(dir.path())
            .env("AIDESK_TEST_VIEWER_CHILD", "1");
        let target = rc_ident::SecretKey::generate().public();
        let mut handle = launch(target, command)?;
        let mut phases = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(10),
            handle.on_session_event(|e| {
                assert_eq!(e.target, target);
                if e.phase == Closed {
                    assert!(marker.exists());
                }
                phases.push(e.phase);
            }),
        )
        .await?;
        assert_eq!(
            phases,
            [Connecting, Waiting, Connected, Paused, Connected, Closed]
        );
        Ok(())
    }
}
