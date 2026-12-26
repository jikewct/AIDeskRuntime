use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::DeviceIdentity;
use reqwest::{Method, StatusCode, Url};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    Device, DeviceMetadata, DevicePage, Session, StorageError, User,
    types::{Challenge, LoginResponse},
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Invalid registration input: {0}")]
    InvalidInput(&'static str),
    #[error("Invalid client configuration: {0}")]
    Configuration(&'static str),
    #[error("Account server request failed")]
    Transport(#[source] reqwest::Error),
    #[error("Unexpected account server response: {0}")]
    Protocol(&'static str),
    #[error("Account server returned HTTP {status} ({code})")]
    Api { status: u16, code: String },
    #[error("Login is required")]
    NotAuthenticated,
    #[error("A session is already active; log out before switching accounts")]
    AlreadyAuthenticated,
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Identity(#[from] crate::IdentityError),
}

impl Error {
    pub fn is_unauthorized(&self) -> bool {
        matches!(self, Self::Api { status: 401, .. })
    }
}

#[derive(Clone, Debug)]
pub struct ClientConfig {
    pub server_url: String,
    pub request_timeout: Duration,
    pub use_proxy_env: bool,
}

impl ClientConfig {
    pub fn new(server_url: impl Into<String>) -> Self {
        Self {
            server_url: server_url.into(),
            request_timeout: Duration::from_secs(15),
            use_proxy_env: true,
        }
    }
}

#[derive(Clone)]
pub struct AuthClient {
    http: reqwest::Client,
    origin: Url,
}

impl AuthClient {
    pub fn new(config: ClientConfig) -> Result<Self, Error> {
        let origin = Url::parse(&config.server_url)
            .map_err(|_| Error::Configuration("invalid server URL"))?;
        if !["http", "https"].contains(&origin.scheme())
            || origin.host_str().is_none()
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
            || origin.path() != "/"
        {
            return Err(Error::Configuration(
                "server URL must be an HTTP(S) origin without credentials, query, fragment or path prefix",
            ));
        }
        if config.request_timeout.is_zero() {
            return Err(Error::Configuration("timeout must be nonzero"));
        }
        let roots =
            rustls::RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|_| Error::Configuration("TLS configuration failed"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let mut builder = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .timeout(config.request_timeout)
            .connect_timeout(config.request_timeout.min(Duration::from_secs(5)))
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never());
        if !config.use_proxy_env {
            builder = builder.no_proxy();
        }
        let http = builder
            .build()
            .map_err(|error| Error::Transport(error.without_url()))?;
        Ok(Self { http, origin })
    }

    pub fn server_origin(&self) -> &str {
        self.origin.as_str()
    }

    async fn send<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        session: Option<&Session>,
    ) -> Result<T, Error> {
        let url = self
            .origin
            .join(path)
            .map_err(|_| Error::Configuration("invalid API path"))?;
        let mut request = self.http.request(method, url);
        if let Some(body) = body {
            request = request.json(&body);
        }
        if let Some(session) = session {
            request = request.bearer_auth(&session.access_token);
        }
        let mut response = request
            .send()
            .await
            .map_err(|error| Error::Transport(error.without_url()))?;
        let status = response.status();
        const MAX_RESPONSE: usize = 1024 * 1024;
        if response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE as u64)
        {
            return Err(Error::Protocol("response exceeds 1 MiB"));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| Error::Transport(error.without_url()))?
        {
            if bytes.len() + chunk.len() > MAX_RESPONSE {
                return Err(Error::Protocol("response exceeds 1 MiB"));
            }
            bytes.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            #[derive(Deserialize)]
            struct Envelope {
                error: Detail,
            }
            #[derive(Deserialize)]
            struct Detail {
                code: String,
            }
            let code = serde_json::from_slice::<Envelope>(&bytes)
                .ok()
                .map(|e| e.error.code)
                .filter(|code| {
                    code.len() <= 64 && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                })
                .unwrap_or_else(|| "http_error".into());
            return Err(Error::Api {
                status: status.as_u16(),
                code,
            });
        }
        if status == StatusCode::NO_CONTENT {
            return serde_json::from_slice(b"null")
                .map_err(|_| Error::Protocol("unexpected empty response"));
        }
        serde_json::from_slice(&bytes).map_err(|_| Error::Protocol("invalid JSON response"))
    }

    pub async fn register_account(&self, username: &str, password: &str) -> Result<User, Error> {
        let username = username.trim().to_ascii_lowercase();
        if !(3..=32).contains(&username.len())
            || !username
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Err(Error::InvalidInput(
                "Username must contain 3-32 ASCII letters, digits, underscores, dots or hyphens",
            ));
        }
        if !(12..=128).contains(&password.chars().count()) || password.len() > 512 {
            return Err(Error::InvalidInput(
                "Password must contain 12-128 characters and at most 512 bytes",
            ));
        }
        self.send(
            Method::POST,
            "api/v1/auth/register",
            Some(json!({"username":username,"password":password})),
            None,
        )
        .await
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<Session, Error> {
        let result: LoginResponse = self
            .send(
                Method::POST,
                "api/v1/auth/login",
                Some(json!({"username":username,"password":password})),
                None,
            )
            .await?;
        if result.token_type != "Bearer"
            || !valid_token(&result.access_token)
            || result.expires_in == 0
        {
            return Err(Error::Protocol("invalid login session"));
        }
        let expires_at = now()?
            .checked_add(result.expires_in)
            .ok_or(Error::Protocol("invalid session expiry"))?;
        Ok(Session {
            access_token: result.access_token,
            expires_at,
            user: result.user,
        })
    }

    pub async fn me(&self, session: &Session) -> Result<User, Error> {
        self.send(Method::GET, "api/v1/auth/me", None, Some(session))
            .await
    }

    pub async fn logout(&self, session: &Session) -> Result<(), Error> {
        self.send(Method::POST, "api/v1/auth/logout", None, Some(session))
            .await
    }

    pub async fn register_device(
        &self,
        session: &Session,
        identity: &DeviceIdentity,
        metadata: &DeviceMetadata,
    ) -> Result<Device, Error> {
        let challenge: Challenge = self
            .send(
                Method::POST,
                "api/v1/devices/challenges",
                Some(json!({"endpoint_id":identity.endpoint_id()})),
                Some(session),
            )
            .await?;
        if challenge.expires_in == 0 {
            return Err(Error::Protocol("challenge is already expired"));
        }
        let signature = identity.sign_registration_challenge(
            &session.user.id,
            &challenge.challenge_id,
            &challenge.message,
        )?;
        let device: Device = self.send(Method::POST, "api/v1/devices/register", Some(json!({
            "challenge_id":challenge.challenge_id,"signature":signature,
            "name":metadata.name,"platform":metadata.platform,"runtime_version":metadata.runtime_version
        })), Some(session)).await?;
        validate_device(&device)?;
        if device.endpoint_id != identity.endpoint_id() {
            return Err(Error::Protocol("registered device identity mismatch"));
        }
        Ok(device)
    }

    /// Obtain a stable code using only possession of the device key.
    pub async fn enroll_device(
        &self,
        identity: &DeviceIdentity,
        metadata: &DeviceMetadata,
    ) -> Result<Device, Error> {
        let challenge: Challenge = self
            .send(
                Method::POST,
                "api/v1/devices/challenges",
                Some(json!({"endpoint_id": identity.endpoint_id()})),
                None,
            )
            .await?;
        if challenge.expires_in == 0 {
            return Err(Error::Protocol("challenge is already expired"));
        }
        let signature =
            identity.sign_device_challenge(None, &challenge.challenge_id, &challenge.message)?;
        let device: Device = self.send(
            Method::POST, "api/v1/devices/register",
            Some(json!({"challenge_id":challenge.challenge_id,"signature":signature,
                "name":metadata.name,"platform":metadata.platform,"runtime_version":metadata.runtime_version})), None,
        ).await?;
        validate_device(&device)?;
        if device.endpoint_id != identity.endpoint_id() {
            return Err(Error::Protocol("registered device identity mismatch"));
        }
        Ok(device)
    }

    pub async fn device_heartbeat(
        &self,
        code: &str,
        identity: &DeviceIdentity,
    ) -> Result<Device, Error> {
        validate_code(code)?;
        let challenge: Challenge = self
            .send(
                Method::POST,
                &format!("api/v1/devices/{code}/heartbeat/challenges"),
                None,
                None,
            )
            .await?;
        if challenge.expires_in == 0 {
            return Err(Error::Protocol("challenge is already expired"));
        }
        let signature = identity.sign_device_challenge(
            Some(code),
            &challenge.challenge_id,
            &challenge.message,
        )?;
        let device: Device = self
            .send(
                Method::POST,
                &format!("api/v1/devices/{code}/heartbeat"),
                Some(json!({"challenge_id":challenge.challenge_id,"signature":signature})),
                None,
            )
            .await?;
        validate_device(&device)?;
        if device.device_code != code || device.endpoint_id != identity.endpoint_id() {
            return Err(Error::Protocol("heartbeat device identity mismatch"));
        }
        Ok(device)
    }

    pub async fn list_devices_page(
        &self,
        session: &Session,
        after_id: Option<&str>,
        limit: u32,
    ) -> Result<DevicePage, Error> {
        if !(1..=100).contains(&limit) {
            return Err(Error::Configuration("page size must be 1-100"));
        }
        let mut path = format!("api/v1/devices?limit={limit}");
        if let Some(id) = after_id {
            validate_id(id)?;
            path.push_str(&format!("&after_id={id}"));
        }
        let page: DevicePage = self.send(Method::GET, &path, None, Some(session)).await?;
        for device in &page.devices {
            validate_device(device)?;
        }
        if let Some(cursor) = &page.next_cursor {
            validate_id(cursor)?;
        }
        Ok(page)
    }

    pub async fn device(&self, session: &Session, code: &str) -> Result<Device, Error> {
        validate_code(code)?;
        let device: Device = self
            .send(
                Method::GET,
                &format!("api/v1/devices/{code}"),
                None,
                Some(session),
            )
            .await?;
        validate_device(&device)?;
        if device.device_code != code {
            return Err(Error::Protocol("device code mismatch"));
        }
        Ok(device)
    }

    pub async fn rename_device(
        &self,
        session: &Session,
        code: &str,
        name: &str,
    ) -> Result<Device, Error> {
        validate_code(code)?;
        let device: Device = self
            .send(
                Method::PATCH,
                &format!("api/v1/devices/{code}"),
                Some(json!({"name":name})),
                Some(session),
            )
            .await?;
        validate_device(&device)?;
        if device.device_code != code {
            return Err(Error::Protocol("device code mismatch"));
        }
        Ok(device)
    }

    pub async fn unbind_device(&self, session: &Session, code: &str) -> Result<(), Error> {
        validate_code(code)?;
        self.send(
            Method::DELETE,
            &format!("api/v1/devices/{code}/binding"),
            None,
            Some(session),
        )
        .await
    }

    pub async fn heartbeat(
        &self,
        session: &Session,
        code: &str,
        identity: &DeviceIdentity,
    ) -> Result<Device, Error> {
        validate_code(code)?;
        let challenge: Challenge = self
            .send(
                Method::POST,
                &format!("api/v1/devices/{code}/heartbeat/challenges"),
                None,
                Some(session),
            )
            .await?;
        if challenge.expires_in == 0 {
            return Err(Error::Protocol("challenge is already expired"));
        }
        let signature = identity.sign_heartbeat_challenge(
            &session.user.id,
            code,
            &challenge.challenge_id,
            &challenge.message,
        )?;
        let device: Device = self
            .send(
                Method::POST,
                &format!("api/v1/devices/{code}/heartbeat"),
                Some(json!({"challenge_id":challenge.challenge_id,"signature":signature})),
                Some(session),
            )
            .await?;
        validate_device(&device)?;
        if device.device_code != code || device.endpoint_id != identity.endpoint_id() {
            return Err(Error::Protocol("heartbeat device identity mismatch"));
        }
        Ok(device)
    }
}

pub(crate) fn now() -> Result<u64, Error> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| Error::Protocol("system clock precedes Unix epoch"))
}

pub(crate) fn valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn validate_id(id: &str) -> Result<u64, Error> {
    id.parse::<u64>()
        .ok()
        .filter(|n| *n > 0 && n.to_string() == id)
        .ok_or(Error::Protocol("invalid resource id"))
}

fn validate_code(code: &str) -> Result<(), Error> {
    if code.len() == 10 && code.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(Error::Protocol("invalid device code"))
    }
}

fn validate_device(device: &Device) -> Result<(), Error> {
    validate_id(&device.id)?;
    validate_code(&device.device_code)?;
    if device.endpoint_id.len() != 64
        || !device
            .endpoint_id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(Error::Protocol("invalid EndpointId"));
    }
    Ok(())
}
