//! Serialize foreground device operations and coordinate presence and account peers.
pub(crate) mod protocol;
use crate::runtime_api::{ApiError, METHODS, VERSION};
use aidesk_device::{DeviceService, Error, LocalDeviceInfo};
use protocol::Operation;
use serde_json::{Value, json};
use tokio::sync::Mutex;

struct Snapshot {
    user: Option<aidesk_device::User>,
    heartbeat: crate::HeartbeatStatus,
}

pub(crate) struct DeviceApi {
    pub(crate) node: std::sync::Weak<aidesk_rc::RcService>,
    service: Mutex<DeviceService>,
    requests: Mutex<()>,
    pub(crate) peers_changed: tokio::sync::Notify,
    pub(crate) stop_requested: tokio::sync::Notify,
    identity: LocalDeviceInfo,
    origin: String,
    snapshot: std::sync::RwLock<Snapshot>,
    peer_sync: std::sync::RwLock<Option<aidesk_rc::AccountPeerSync>>,
}

impl DeviceApi {
    pub(crate) fn new(service: DeviceService) -> Self {
        let identity = service.local_device_info();
        let origin = service.server_origin().to_owned();
        Self {
            node: Default::default(),
            snapshot: std::sync::RwLock::new(Snapshot {
                user: service.current_user().cloned(),
                heartbeat: crate::HeartbeatStatus {
                    device_code: service.local_device().map(|d| d.device_code.clone()),
                    ..Default::default()
                },
            }),
            service: Mutex::new(service),
            requests: Mutex::new(()),
            peers_changed: tokio::sync::Notify::new(),
            stop_requested: tokio::sync::Notify::new(),
            identity,
            origin,
            peer_sync: std::sync::RwLock::new(None),
        }
    }

    pub(crate) fn identity(&self) -> &LocalDeviceInfo {
        &self.identity
    }

    pub(crate) async fn resolve_endpoint(&self, device_code: String) -> Result<String, ApiError> {
        let device = self
            .execute(Operation::Get(protocol::Code {
                device_code: device_code.clone(),
            }))
            .await?;
        if device["device_code"] != device_code {
            return Err(ApiError::new("protocol_error", "Unexpected device code"));
        }
        device["endpoint_id"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| ApiError::new("protocol_error", "Missing endpoint ID"))
    }

    async fn execute(&self, operation: Operation) -> std::result::Result<Value, ApiError> {
        match operation {
            Operation::Status => {
                let state = self.snapshot.read().unwrap();
                return Ok(json!(crate::RuntimeStatus {
                    version: env!("CARGO_PKG_VERSION").into(),
                    endpoint_id: self.identity.endpoint_id.clone(),
                    device_code: state.heartbeat.device_code.clone(),
                    user: state.user.clone(),
                    heartbeat: state.heartbeat.clone(),
                    node_running: self.node.upgrade().is_some_and(|rc| !rc.is_closed()),
                }));
            }
            Operation::Info => {
                return Ok(json!({
                    "api_version": VERSION, "runtime_version": env!("CARGO_PKG_VERSION"),
                    "server_origin": self.origin, "endpoint_id": self.identity.endpoint_id,
                    "methods": METHODS, "heartbeat": self.heartbeat_status(),
                }));
            }
            Operation::Stop => {
                // IPC drains this response and all accepted writes before closing.
                self.stop_requested.notify_one();
                return Ok(Value::Null);
            }
            Operation::Identity => return Ok(json!(self.identity)),
            Operation::HeartbeatStatus => return Ok(json!(self.heartbeat_status())),
            _ => {}
        }
        // Concurrent project and AI RPCs each resolve the target via device.get.
        // Queue these reads, but still reject competing writes before side effects.
        let _request = if matches!(operation, Operation::Get(_)) {
            self.requests.lock().await
        } else {
            self.requests.try_lock().map_err(|_| {
                ApiError::new("busy", "Another account or device request is in progress")
            })?
        };
        let mut service = self.service.lock().await;
        match operation {
            Operation::DeviceCode => {
                let code = service.get_device_code().await?;
                self.snapshot.write().unwrap().heartbeat.device_code = Some(code.clone());
                Ok(json!({"device_code": code}))
            }
            Operation::Heartbeat => Ok(json!(self.report_presence(&mut service).await?)),
            Operation::Register(p) => Ok(json!(service.register(&p.username, &p.password).await?)),
            _ => {
                let may_enroll = matches!(operation, Operation::Login(_) | Operation::BindDevice);
                let result = self.account_request(&mut service, operation).await;
                self.update_account(&service, may_enroll);
                if may_enroll && result.is_ok() {
                    self.peers_changed.notify_one();
                }
                if service.current_user().is_none()
                    || result
                        .as_ref()
                        .is_err_and(|e| e.code == "credential_store_error")
                {
                    self.sync_account_peers(&[])?;
                }
                result
            }
        }
    }

    /// Account operations share credentials but never drive device presence.
    async fn account_request(
        &self,
        service: &mut DeviceService,
        operation: Operation,
    ) -> std::result::Result<Value, ApiError> {
        let previous = service.current_user().map(|u| u.id.clone());
        if let Operation::Login(p) = operation {
            let result = service.login(&p.username, &p.password).await;
            if previous.as_deref() != service.current_user().map(|u| u.id.as_str()) {
                self.sync_account_peers(&[])?;
            }
            let login = result?;
            return Ok(json!({
                "user": login.user,
                "device_bound": login.binding.is_ok(),
                "binding_error": login.binding.err().map(ApiError::from),
            }));
        }
        if matches!(operation, Operation::Logout) {
            service.logout().await?;
            return Ok(Value::Null);
        }
        let user = if matches!(operation, Operation::Restore | Operation::Me) {
            service.restore_session().await?
        } else {
            service.sync_session().await?
        };
        if previous.as_deref() != user.map(|u| u.id.as_str()) {
            self.sync_account_peers(&[])?;
        }
        match operation {
            Operation::Restore => Ok(json!({"authenticated": user.is_some(), "user": user})),
            _ if user.is_none() => Err(Error::NotAuthenticated.into()),
            Operation::Me => Ok(json!(user)),
            Operation::BindDevice => Ok(json!(service.bind_device().await?)),
            Operation::List | Operation::Directory => {
                let devices = service.list_devices().await?;
                self.sync_directory_peers(&devices)?;
                if matches!(operation, Operation::Directory) {
                    Ok(json!({"user": service.current_user(), "devices": devices}))
                } else {
                    Ok(json!(devices))
                }
            }
            Operation::Get(p) => Ok(json!(service.device(&p.device_code).await?)),
            Operation::Rename(p) => {
                Ok(json!(service.rename_device(&p.device_code, &p.name).await?))
            }
            Operation::Unbind(p) => {
                service.unbind_device(&p.device_code).await?;
                self.sync_account_peers(&[])?;
                self.peers_changed.notify_one();
                Ok(Value::Null)
            }
            _ => unreachable!(),
        }
    }

    pub(crate) fn heartbeat_status(&self) -> crate::heartbeat::Status {
        self.snapshot.read().unwrap().heartbeat.clone()
    }

    pub(crate) fn set_heartbeat_status(&self, status: crate::heartbeat::Status) {
        let mut state = self.snapshot.write().unwrap();
        state.heartbeat = crate::HeartbeatStatus {
            device_code: state.heartbeat.device_code.clone().or(status.device_code),
            ..status
        };
    }

    /// Run one automatic heartbeat without accessing account storage.
    pub(crate) async fn heartbeat_tick(
        &self,
    ) -> std::result::Result<aidesk_device::Device, ApiError> {
        let mut service = self.service.try_lock().map_err(|_| {
            ApiError::new("busy", "Another account or device request is in progress")
        })?;
        self.report_presence(&mut service).await
    }

    async fn report_presence(
        &self,
        service: &mut DeviceService,
    ) -> std::result::Result<aidesk_device::Device, ApiError> {
        let result = service.heartbeat().await;
        self.snapshot.write().unwrap().heartbeat.device_code =
            service.local_device().map(|d| d.device_code.clone());
        result.map_err(Into::into)
    }

    fn update_account(&self, service: &DeviceService, may_enroll: bool) {
        let mut state = self.snapshot.write().unwrap();
        state.user = service.current_user().cloned();
        // Directory reads and session changes do not own the device identity.
        if may_enroll {
            state.heartbeat.device_code = service.local_device().map(|d| d.device_code.clone());
        }
    }

    /// Revalidate remote-control membership even when the lobby is closed.
    pub(crate) async fn refresh_account_peers(&self) {
        let mut service = self.service.lock().await;
        let devices = match service.sync_session().await {
            Ok(Some(_)) => service.list_devices().await.ok(),
            _ => None,
        };
        self.update_account(&service, false);
        let _ = self.sync_directory_peers(devices.as_deref().unwrap_or_default());
    }

    pub(crate) fn set_peer_sync(&self, sync: Option<aidesk_rc::AccountPeerSync>) {
        let mut current = self.peer_sync.write().unwrap();
        if let Some(previous) = current.take() {
            let _ = previous(&[]);
        }
        *current = sync;
    }

    fn sync_directory_peers(
        &self,
        devices: &[aidesk_device::Device],
    ) -> std::result::Result<(), ApiError> {
        // An unbound local identity must not act as an account member.
        let peers = if devices
            .iter()
            .any(|device| device.endpoint_id == self.identity.endpoint_id)
        {
            devices
                .iter()
                .filter(|device| device.endpoint_id != self.identity.endpoint_id)
                .map(|device| device.endpoint_id.clone())
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        self.sync_account_peers(&peers)
    }

    fn sync_account_peers(&self, peers: &[String]) -> std::result::Result<(), ApiError> {
        if let Some(sync) = self.peer_sync.read().unwrap().as_ref() {
            sync(peers).map_err(|_| {
                ApiError::new("identity_error", "Cannot update account peer discovery")
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
