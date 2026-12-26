//! One presence worker per owning Host; attached lobbies only read its state.
use crate::device_api::DeviceApi;
use serde::Serialize;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{sync::watch, task::JoinHandle};

const PERIOD: Duration = Duration::from_secs(30);
const RETRY: Duration = Duration::from_secs(5);
const MAX_RETRY: Duration = Duration::from_secs(60);

#[derive(Clone, Serialize, serde::Deserialize)]
pub struct Status {
    pub state: String,
    pub device_code: Option<String>,
    /// Unix seconds of the last successful automatic heartbeat, not an online flag.
    pub last_success_at: Option<u64>,
    pub error: Option<String>,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: "stopped".into(),
            device_code: None,
            last_success_at: None,
            error: None,
        }
    }
}

pub(crate) struct Heartbeat(Mutex<Option<(watch::Sender<bool>, JoinHandle<()>)>>);

impl Heartbeat {
    pub(crate) fn start(devices: Arc<DeviceApi>) -> Self {
        Self::start_with_timing(devices, PERIOD, RETRY)
    }

    pub(super) fn start_with_timing(
        devices: Arc<DeviceApi>,
        period: Duration,
        retry: Duration,
    ) -> Self {
        devices.set_heartbeat_status(Status {
            state: "starting".into(),
            ..Default::default()
        });
        let (stop, mut stopped) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut backoff = retry;
            while !*stopped.borrow() {
                let result = devices.heartbeat_tick().await;
                let previous = devices.heartbeat_status();
                let mut status = Status {
                    last_success_at: previous.last_success_at,
                    device_code: previous.device_code,
                    ..Default::default()
                };
                let delay = match result {
                    Ok(device) => {
                        status.state = "online".into();
                        status.device_code = Some(device.device_code);
                        status.last_success_at = SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .ok()
                            .map(|time| time.as_secs());
                        backoff = retry;
                        period
                    }
                    Err(error) => {
                        status.error = Some(error.code.into());
                        match error.code {
                            "busy" => {
                                status.state = "busy".into();
                                retry
                            }
                            "network_error" | "rate_limited" | "server_error" => {
                                status.state = "retrying".into();
                                let delay = backoff;
                                backoff = (backoff * 2).min(MAX_RETRY);
                                delay
                            }
                            _ => {
                                status.state = "error".into();
                                backoff = retry;
                                period
                            }
                        }
                    }
                };
                devices.set_heartbeat_status(status);
                if *stopped.borrow() {
                    break;
                }
                tokio::select! {
                    _ = stopped.changed() => break,
                    _ = tokio::time::sleep(delay) => {},
                }
            }
            let mut status = devices.heartbeat_status();
            status.state = "stopped".into();
            status.device_code = None;
            devices.set_heartbeat_status(status);
        });
        Self(Mutex::new(Some((stop, task))))
    }

    pub(crate) async fn stop(&self) {
        let worker = self.0.lock().unwrap().take();
        if let Some((stop, task)) = worker {
            let _ = stop.send(true);
            let _ = task.await;
        }
    }
}

impl Drop for Heartbeat {
    fn drop(&mut self) {
        if let Some((stop, _)) = self.0.lock().unwrap().take() {
            let _ = stop.send(true);
        }
    }
}
