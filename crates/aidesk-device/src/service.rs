use crate::{
    AuthClient, Device, DeviceIdentity, Error, IdentityError, LocalDeviceInfo, Session,
    SessionStore, StorageError, User,
    client::{now, valid_token, validate_id},
    default_data_dir,
    types::DeviceMetadata,
};
use std::{path::PathBuf, sync::Arc};

/// Login can succeed even if binding needs a manual retry.
pub struct LoginResult {
    pub user: User,
    pub binding: Result<Device, Error>,
}

pub struct DeviceService {
    client: AuthClient,
    store: Arc<dyn SessionStore>,
    session: Option<Session>,
    identity: DeviceIdentity,
    key_path: PathBuf,
    local_device: Option<Device>,
}

impl DeviceService {
    /// Load or create the local key without contacting the server.
    pub async fn new(client: AuthClient, store: Arc<dyn SessionStore>) -> Result<Self, Error> {
        Self::with_data_dir(client, store, default_data_dir()?).await
    }

    /// Use a separate data directory for each local identity.
    pub async fn with_data_dir(
        client: AuthClient,
        store: Arc<dyn SessionStore>,
        dir: impl Into<PathBuf>,
    ) -> Result<Self, Error> {
        let key_path =
            std::path::absolute(dir.into().join("device.key")).map_err(IdentityError::from)?;
        let path = key_path.clone();
        let identity = tokio::task::spawn_blocking(move || DeviceIdentity::load_or_create(path))
            .await
            .map_err(|_| IdentityError::InitializationFailed)??;
        Ok(Self {
            client,
            store,
            session: None,
            identity,
            key_path,
            local_device: None,
        })
    }

    /// Return public identity details for the local node.
    pub fn local_device_info(&self) -> LocalDeviceInfo {
        LocalDeviceInfo {
            endpoint_id: self.identity.endpoint_id(),
            key_path: self.key_path.clone(),
        }
    }

    /// Return the active user without making a request.
    pub fn current_user(&self) -> Option<&User> {
        self.session.as_ref().map(|s| &s.user)
    }

    /// Return the server scope used for credentials.
    pub fn server_origin(&self) -> &str {
        self.client.server_origin()
    }

    /// Return the last confirmed local device, if enrolled.
    pub fn local_device(&self) -> Option<&Device> {
        self.local_device.as_ref()
    }

    fn metadata() -> DeviceMetadata {
        DeviceMetadata {
            name: match std::env::consts::OS {
                "macos" => "Mac",
                "windows" => "Windows PC",
                "linux" => "Linux PC",
                _ => "AIDesk Device",
            }
            .into(),
            platform: std::env::consts::OS.into(),
            runtime_version: env!("CARGO_PKG_VERSION").into(),
        }
    }

    /// Obtain a stable device code once per process, without signing in.
    pub async fn get_device_code(&mut self) -> Result<String, Error> {
        if let Some(device) = &self.local_device {
            return Ok(device.device_code.clone());
        }
        let mut device = self
            .client
            .enroll_device(&self.identity, &Self::metadata(), None)
            .await?;
        device.is_current = true;
        let code = device.device_code.clone();
        self.local_device = Some(device);
        Ok(code)
    }

    /// Report presence independently of account credentials.
    pub async fn heartbeat(&mut self) -> Result<Device, Error> {
        let code = self.get_device_code().await?;
        let mut result = self.client.device_heartbeat(&code, &self.identity).await;
        match &mut result {
            Ok(device) => {
                device.is_current = true;
                self.local_device = Some(device.clone());
            }
            Err(Error::Api { status: 404, .. }) => self.local_device = None,
            _ => {}
        }
        result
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

    /// Create an account without signing in.
    pub async fn register(&self, username: &str, password: &str) -> Result<User, Error> {
        self.client.register_account(username, password).await
    }

    /// Explicitly validate stored credentials without binding the device.
    pub async fn restore_session(&mut self) -> Result<Option<&User>, Error> {
        self.session = None;
        self.sync_session().await
    }

    /// Only verify with the server when credentials change.
    pub async fn sync_session(&mut self) -> Result<Option<&User>, Error> {
        let stored = self.load().await.inspect_err(|_| self.session = None)?;
        let Some(mut session) = stored else {
            self.session = None;
            return Ok(None);
        };
        if !valid_token(&session.access_token) || session.expires_at <= now()? {
            self.clear().await?;
            return Ok(None);
        }
        if self
            .session
            .as_ref()
            .is_some_and(|s| s.access_token == session.access_token)
        {
            return Ok(self.current_user());
        }
        self.session = None;
        match self.client.me(&session).await {
            Ok(user) => {
                validate_id(&user.id)?;
                session.user = user;
                self.session = Some(session);
                Ok(self.current_user())
            }
            Err(error) if error.is_unauthorized() => {
                self.clear().await?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Persist the login, then try to bind this device exactly once.
    pub async fn login(&mut self, username: &str, password: &str) -> Result<LoginResult, Error> {
        if self.sync_session().await?.is_some() {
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
        let binding = self.bind_device().await;
        match binding {
            Err(error) if self.session.is_none() => Err(error),
            binding => Ok(LoginResult { user, binding }),
        }
    }

    /// Revoke the session, keeping device identity and presence intact.
    pub async fn logout(&mut self) -> Result<(), Error> {
        match self.sync_session().await {
            // Only an explicit logout discards an unreadable session. There is
            // no usable token to revoke in this case.
            Err(Error::Storage(StorageError::InvalidData)) => return self.clear().await,
            Err(error) => return Err(error),
            Ok(None) => return Ok(()),
            Ok(Some(_)) => {}
        }
        let result = self.client.logout(&self.session()?).await;
        match result {
            Ok(()) => self.clear().await,
            Err(error) if error.is_unauthorized() => self.clear().await,
            // Keep the token so a network failure can be retried for real revocation.
            Err(error) => Err(error),
        }
    }

    /// Bind explicitly using the account token and proof of key ownership.
    pub async fn bind_device(&mut self) -> Result<Device, Error> {
        let session = self.session()?;
        let code = self.get_device_code().await?;
        let mut metadata = Self::metadata();
        if let Some(device) = &self.local_device {
            metadata.name.clone_from(&device.name);
        }
        let result = self
            .client
            .enroll_device(&self.identity, &metadata, Some(&session))
            .await;
        let mut device = self.checked(result).await?;
        device.is_current = true;
        if device.device_code != code {
            self.local_device = None;
            return Err(Error::Protocol("bound device code mismatch"));
        }
        if let Some(local) = &mut self.local_device {
            local.name.clone_from(&device.name);
        }
        Ok(device)
    }

    /// Fetch all pages of the current account's devices without caching them.
    pub async fn list_devices(&mut self) -> Result<Vec<Device>, Error> {
        let session = self.session()?;
        let result = self.client.list_devices(&session).await;
        let mut devices = self.checked(result).await?;
        let endpoint = self.identity.endpoint_id();
        for device in &mut devices {
            device.is_current = device.endpoint_id == endpoint;
        }
        Ok(devices)
    }

    /// Look up a device in the signed-in account.
    pub async fn device(&mut self, code: &str) -> Result<Device, Error> {
        let result = self.client.device(&self.session()?, code).await;
        let mut device = self.checked(result).await?;
        device.is_current = device.endpoint_id == self.identity.endpoint_id();
        Ok(device)
    }

    /// Rename an account device.
    pub async fn rename_device(&mut self, code: &str, name: &str) -> Result<Device, Error> {
        let result = self
            .client
            .rename_device(&self.session()?, code, name)
            .await;
        let mut device = self.checked(result).await?;
        device.is_current = device.endpoint_id == self.identity.endpoint_id();
        if let Some(local) = self.local_device.as_mut().filter(|d| d.device_code == code) {
            local.name.clone_from(&device.name);
        }
        Ok(device)
    }

    /// Remove an account binding without changing device identity.
    pub async fn unbind_device(&mut self, code: &str) -> Result<(), Error> {
        let result = self.client.unbind_device(&self.session()?, code).await;
        self.checked(result).await
    }
}
