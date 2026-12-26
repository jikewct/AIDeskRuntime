//! Serialize foreground device operations and coordinate presence and account peers.
mod protocol;
use aidesk_device::{DeviceService, Error, LocalDeviceInfo};
use protocol::{ApiError, METHODS, Operation, VERSION};
use serde_json::{Value, json};
use tokio::sync::Mutex;

pub(crate) struct DeviceApi {
    service: Mutex<DeviceService>,
    requests: Mutex<()>,
    pub(crate) stop_requested: tokio::sync::Notify,
    identity: LocalDeviceInfo,
    origin: String,
    heartbeat: std::sync::RwLock<crate::heartbeat::Status>,
    peer_sync: std::sync::RwLock<Option<aidesk_rc::AccountPeerSync>>,
}

impl DeviceApi {
    pub(crate) fn new(service: DeviceService) -> Self {
        let identity = service.local_device_info();
        let origin = service.server_origin().to_owned();
        Self {
            service: Mutex::new(service),
            requests: Mutex::new(()),
            stop_requested: tokio::sync::Notify::new(),
            identity,
            origin,
            heartbeat: std::sync::RwLock::new(crate::heartbeat::Status::default()),
            peer_sync: std::sync::RwLock::new(None),
        }
    }

    pub(crate) fn identity(&self) -> &LocalDeviceInfo {
        &self.identity
    }

    async fn execute(&self, operation: Operation) -> std::result::Result<Value, ApiError> {
        match operation {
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
        // Reject concurrent foreground requests before side effects. A foreground
        // request may wait for an accepted heartbeat, then takes precedence over
        // the next background tick. rc and diagnostic reads never wait here.
        let _request = self.requests.try_lock().map_err(|_| {
            ApiError::new("busy", "Another account or device request is in progress")
        })?;
        let mut service = self.service.lock().await;
        match operation {
            Operation::DeviceCode => {
                let code = service.get_device_code().await?;
                self.heartbeat.write().unwrap().device_code = Some(code.clone());
                Ok(json!({"device_code": code}))
            }
            Operation::Heartbeat => Ok(json!(self.report_presence(&mut service).await?)),
            Operation::Register(p) => Ok(json!(service.register(&p.username, &p.password).await?)),
            _ => {
                let result = self.account_request(&mut service, operation).await;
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
            self.heartbeat.write().unwrap().device_code =
                service.local_device().map(|d| d.device_code.clone());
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
                Ok(Value::Null)
            }
            _ => unreachable!(),
        }
    }

    pub(crate) fn heartbeat_status(&self) -> crate::heartbeat::Status {
        self.heartbeat.read().unwrap().clone()
    }

    pub(crate) fn set_heartbeat_status(&self, status: crate::heartbeat::Status) {
        *self.heartbeat.write().unwrap() = status;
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
        self.heartbeat.write().unwrap().device_code =
            service.local_device().map(|d| d.device_code.clone());
        result.map_err(Into::into)
    }

    /// Revalidate remote-control membership even when the lobby is closed.
    pub(crate) async fn refresh_account_peers(&self) {
        let mut service = self.service.lock().await;
        let devices = match service.sync_session().await {
            Ok(Some(_)) => service.list_devices().await.ok(),
            _ => None,
        };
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
