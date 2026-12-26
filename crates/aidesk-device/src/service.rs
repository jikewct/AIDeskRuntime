use crate::{
    AuthClient, Device, DeviceIdentity, DeviceMetadata, Error, IdentityError, LocalDeviceInfo,
    Session, SessionStore, StorageError, User,
    client::{now, valid_token, validate_id},
    default_data_dir,
};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, path::PathBuf, sync::Arc};

pub struct DeviceService {
    client: AuthClient,
    store: Arc<dyn SessionStore>,
    session: Option<Session>,
    devices: Vec<Device>,
    identity_path: Option<PathBuf>,
    identity: Option<Arc<DeviceIdentity>>,
    local_device: Option<Device>,
}

impl DeviceService {
    pub fn new(client: AuthClient, store: Arc<dyn SessionStore>) -> Self {
        Self {
            client,
            store,
            session: None,
            devices: Vec::new(),
            identity_path: None,
            identity: None,
            local_device: None,
        }
    }

    /// Separate directories represent separate device identities, even when
    /// they use the same account. This does not change credential-store scope.
    pub fn with_data_dir(
        client: AuthClient,
        store: Arc<dyn SessionStore>,
        data_dir: impl Into<PathBuf>,
    ) -> Self {
        let mut service = Self::new(client, store);
        service.identity_path = Some(data_dir.into().join("device.key"));
        service
    }

    /// Initializes the local identity without requiring a login or network.
    pub async fn prepare_local_identity(&mut self) -> Result<LocalDeviceInfo, Error> {
        if self.identity.is_none() {
            let path = match &self.identity_path {
                Some(path) => path.clone(),
                None => default_data_dir()?.join("device.key"),
            };
            let path = if path.is_absolute() {
                path
            } else {
                std::env::current_dir()
                    .map_err(IdentityError::from)?
                    .join(path)
            };
            let key_path = path.clone();
            let identity =
                tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(key_path))
                    .await
                    .map_err(|_| IdentityError::InitializationFailed)??;
            self.identity_path = Some(path);
            self.identity = Some(Arc::new(identity));
        }
        self.local_device_info()
            .ok_or_else(|| IdentityError::InitializationFailed.into())
    }

    pub fn local_device_info(&self) -> Option<LocalDeviceInfo> {
        Some(LocalDeviceInfo {
            endpoint_id: self.identity.as_ref()?.endpoint_id(),
            key_path: self.identity_path.as_ref()?.clone(),
        })
    }

    async fn identity(&mut self) -> Result<Arc<DeviceIdentity>, Error> {
        self.prepare_local_identity().await?;
        self.identity
            .clone()
            .ok_or_else(|| IdentityError::InitializationFailed.into())
    }

    pub fn current_user(&self) -> Option<&User> {
        self.session.as_ref().map(|s| &s.user)
    }

    pub fn server_origin(&self) -> &str {
        self.client.server_origin()
    }

    /// Re-read shared credentials after another CLI or UI has logged in/out.
    /// Keep the prepared identity, but never retain an old account's snapshot.
    pub async fn reload_session(&mut self) -> Result<bool, Error> {
        self.session = None;
        self.devices.clear();
        self.restore_session().await
    }
    /// In-memory snapshot from the last successful fetch or device operation.
    pub fn cached_devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn local_device(&self) -> Option<&Device> {
        self.local_device.as_ref()
    }

    async fn load(&self) -> Result<Option<Session>, Error> {
        let store = self.store.clone();
        let scope = self.client.server_origin().to_owned();
        tokio::task::spawn_blocking(move || store.load(&scope))
            .await
            .map_err(|_| StorageError::Unavailable)?
            .map_err(Into::into)
    }

    async fn save(&self, session: Session) -> Result<(), Error> {
        let store = self.store.clone();
        let scope = self.client.server_origin().to_owned();
        tokio::task::spawn_blocking(move || store.save(&scope, &session))
            .await
            .map_err(|_| StorageError::Unavailable)?
            .map_err(Into::into)
    }

    async fn clear(&mut self) -> Result<(), Error> {
        self.session = None;
        self.devices.clear();
        let store = self.store.clone();
        let scope = self.client.server_origin().to_owned();
        tokio::task::spawn_blocking(move || store.clear(&scope))
            .await
            .map_err(|_| StorageError::Unavailable)?
            .map_err(Into::into)
    }

    async fn checked<T>(&mut self, result: Result<T, Error>) -> Result<T, Error> {
        if result.as_ref().is_err_and(|e| e.is_unauthorized()) {
            self.clear().await?;
        }
        result
    }

    fn session(&self) -> Result<Session, Error> {
        self.session.clone().ok_or(Error::NotAuthenticated)
    }

    pub async fn register_account(&self, username: &str, password: &str) -> Result<User, Error> {
        self.client.register_account(username, password).await
    }

    /// Validates a persisted token with the server before exposing a user profile.
    pub async fn restore_session(&mut self) -> Result<bool, Error> {
        if self.session.is_some() {
            return Ok(true);
        }
        let Some(mut session) = self.load().await? else {
            return Ok(false);
        };
        if !valid_token(&session.access_token) || session.expires_at <= now()? {
            self.clear().await?;
            return Ok(false);
        }
        match self.client.me(&session).await {
            Ok(user) => {
                validate_id(&user.id)?;
                session.user = user;
                self.save(session.clone()).await?;
                self.session = Some(session);
                Ok(true)
            }
            Err(error) if error.is_unauthorized() => {
                self.clear().await?;
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    pub async fn login(&mut self, username: &str, password: &str) -> Result<User, Error> {
        if self.restore_session().await? {
            return Err(Error::AlreadyAuthenticated);
        }
        let session = self.client.login(username, password).await?;
        validate_id(&session.user.id)?;
        if let Err(error) = self.save(session.clone()).await {
            let _ = self.client.logout(&session).await;
            return Err(error);
        }
        let user = session.user.clone();
        self.session = Some(session);
        self.devices.clear();
        Ok(user)
    }

    pub async fn logout(&mut self) -> Result<(), Error> {
        if self.session.is_none() && !self.restore_session().await? {
            return self.clear().await;
        }
        let result = self.client.logout(&self.session()?).await;
        match result {
            Ok(()) => self.clear().await,
            Err(error) if error.is_unauthorized() => self.clear().await,
            // Keep the token so a network failure can be retried for real revocation.
            Err(error) => Err(error),
        }
    }

    pub async fn me(&mut self) -> Result<User, Error> {
        let result = self.client.me(&self.session()?).await;
        let user = self.checked(result).await?;
        let mut session = self.session()?;
        session.user = user.clone();
        self.save(session.clone()).await?;
        self.session = Some(session);
        Ok(user)
    }

    pub async fn register_local_device(
        &mut self,
        metadata: &DeviceMetadata,
    ) -> Result<Device, Error> {
        let session = self.session()?;
        let identity = self.identity().await?;
        let result = self
            .client
            .register_device(&session, &identity, metadata)
            .await;
        let device = self.checked(result).await?;
        self.remember_local_registration().await?;
        self.cache(device.clone());
        Ok(device)
    }

    pub async fn refresh_devices(&mut self) -> Result<&[Device], Error> {
        let session = self.session()?;
        let mut devices = Vec::new();
        let mut ids = HashSet::new();
        let mut after: Option<String> = None;
        loop {
            let result = self
                .client
                .list_devices_page(&session, after.as_deref(), 100)
                .await;
            let page = self.checked(result).await?;
            for device in page.devices {
                if !ids.insert(device.id.clone()) {
                    return Err(Error::Protocol("duplicate device in pagination"));
                }
                devices.push(device);
            }
            match page.next_cursor {
                None => break,
                Some(next) => {
                    let next_value = validate_id(&next)?;
                    if after.as_ref().is_some_and(|previous| {
                        validate_id(previous).is_ok_and(|value| next_value <= value)
                    }) {
                        return Err(Error::Protocol("pagination cursor did not advance"));
                    }
                    after = Some(next);
                }
            }
        }
        self.devices = devices;
        Ok(&self.devices)
    }

    pub async fn device(&mut self, code: &str) -> Result<Device, Error> {
        let result = self.client.device(&self.session()?, code).await;
        self.checked(result).await
    }

    /// Registration and presence never read account credentials.
    pub async fn enroll_local_device(
        &mut self,
        metadata: &DeviceMetadata,
    ) -> Result<Device, Error> {
        let identity = self.identity().await?;
        let device = self.client.enroll_device(&identity, metadata).await?;
        self.local_device = Some(device.clone());
        Ok(device)
    }

    pub async fn heartbeat_local_device(
        &mut self,
        metadata: &DeviceMetadata,
    ) -> Result<Option<Device>, Error> {
        if self.local_device.is_none() {
            self.enroll_local_device(metadata).await?;
        }
        let code = self.local_device.as_ref().unwrap().device_code.clone();
        let identity = self.identity().await?;
        let result = self.client.device_heartbeat(&code, &identity).await;
        // A reset/replaced server may have forgotten this identity. Re-enroll
        // on the next tick without ever replacing the local key.
        if matches!(&result, Err(Error::Api { status: 404, .. })) {
            self.local_device = None;
        }
        let device = result?;
        self.local_device = Some(device.clone());
        Ok(Some(device))
    }

    /// Account binding and membership are separate from device presence.
    /// Remember known bindings across restarts so explicit unbinds persist.
    pub async fn sync_account_devices(&mut self, metadata: &DeviceMetadata) -> Result<(), Error> {
        if !self.reload_session().await? {
            return Err(Error::NotAuthenticated);
        }
        let endpoint = self.prepare_local_identity().await?.endpoint_id;
        let code = self
            .refresh_devices()
            .await?
            .iter()
            .find(|device| device.endpoint_id == endpoint)
            .map(|device| device.device_code.clone());
        match code {
            Some(_) => {
                self.remember_local_registration().await?;
            }
            None => {
                let marker = self.local_registration_marker()?;
                let known = tokio::task::spawn_blocking(move || marker.try_exists())
                    .await
                    .map_err(|_| IdentityError::InitializationFailed)?
                    .map_err(IdentityError::from)?;
                if known {
                    return Ok(());
                }
                self.register_local_device(metadata).await?;
            }
        }
        Ok(())
    }

    fn local_registration_marker(&self) -> Result<PathBuf, Error> {
        let identity = self
            .local_device_info()
            .ok_or(IdentityError::InitializationFailed)?;
        let user = self.current_user().ok_or(Error::NotAuthenticated)?;
        let origin: String = Sha256::digest(self.server_origin().as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(identity
            .key_path
            .with_file_name("registrations")
            .join(format!("{origin}-{}-{}", user.id, identity.endpoint_id)))
    }

    async fn remember_local_registration(&self) -> Result<(), Error> {
        let marker = self.local_registration_marker()?;
        tokio::task::spawn_blocking(move || -> Result<(), IdentityError> {
            let mut directory = std::fs::DirBuilder::new();
            directory.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                directory.mode(0o700);
            }
            directory.create(marker.parent().ok_or(IdentityError::InitializationFailed)?)?;
            let mut file = std::fs::OpenOptions::new();
            file.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                file.mode(0o600);
            }
            match file.open(marker) {
                Ok(_) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(error) => Err(error.into()),
            }
        })
        .await
        .map_err(|_| IdentityError::InitializationFailed)??;
        Ok(())
    }

    pub async fn heartbeat(&mut self, code: &str) -> Result<Device, Error> {
        let identity = self.identity().await?;
        let device = self.client.device_heartbeat(code, &identity).await?;
        self.local_device = Some(device.clone());
        // Keep the account snapshot's binding metadata intact.
        if let Some(cached) = self.devices.iter_mut().find(|d| d.device_code == code) {
            cached.online = device.online;
            cached.last_seen_at = device.last_seen_at.clone();
        }
        Ok(device)
    }

    pub async fn rename_device(&mut self, code: &str, name: &str) -> Result<Device, Error> {
        let result = self
            .client
            .rename_device(&self.session()?, code, name)
            .await;
        let device = self.checked(result).await?;
        self.cache(device.clone());
        Ok(device)
    }

    pub async fn unbind_device(&mut self, code: &str) -> Result<(), Error> {
        let result = self.client.unbind_device(&self.session()?, code).await;
        self.checked(result).await?;
        self.devices.retain(|d| d.device_code != code);
        Ok(())
    }

    fn cache(&mut self, device: Device) {
        match self.devices.iter_mut().find(|d| d.id == device.id) {
            Some(existing) => *existing = device,
            None => self.devices.push(device),
        }
    }
}
