use crate::RuntimeClient;
use anyhow::Result;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Codex,
    #[value(name = "claude_code", alias = "claude-code")]
    ClaudeCode,
}
impl Provider {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude_code",
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderInfo {
    pub provider: Provider,
    pub installed: bool,
    pub version: Option<String>,
    pub auth_state: String,
    pub capabilities: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub is_default: bool,
    pub reasoning_efforts: Vec<String>,
    pub default_reasoning_effort: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelList {
    pub provider: Provider,
    pub models: Vec<ModelInfo>,
    pub source: String,
    pub cached: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiConfig {
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

/// Outer None preserves the field, Some(None) clears it.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ConfigPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<Option<String>>,
}
#[derive(Debug, Clone, Serialize)]
pub struct SendOptions {
    pub turn_id: Uuid,
    pub provider: Option<Provider>,
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}
impl Default for SendOptions {
    fn default() -> Self {
        Self {
            turn_id: Uuid::new_v4(),
            provider: None,
            model: None,
            reasoning_effort: None,
        }
    }
}
impl SendOptions {
    pub fn new(provider: Provider) -> Self {
        Self {
            provider: Some(provider),
            ..Default::default()
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Turn {
    pub turn_id: Uuid,
    pub state: String,
    pub provider: Provider,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiStatus {
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub provider: Option<Provider>,
    pub active_turn_id: Option<Uuid>,
    pub last_turn_id: Option<Uuid>,
    pub state: String,
    pub last_seq: u64,
    pub error_code: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenUsage {
    pub scope: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiEvent {
    pub v: u8,
    pub seq: u64,
    pub ts: u64,
    pub turn_id: Uuid,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overrides: Option<AiConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
}
impl AiEvent {
    pub fn terminal(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "turn.completed" | "turn.cancelled" | "turn.interrupted" | "turn.failed"
        )
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub struct EventPage {
    pub events: Vec<AiEvent>,
    pub next_seq: u64,
    pub has_more: bool,
}
impl EventPage {
    pub fn finished(&self, id: &Uuid) -> bool {
        self.events.iter().any(|e| e.turn_id == *id && e.terminal())
    }
}

pub struct AiClient<'a> {
    client: &'a RuntimeClient,
    code: Option<&'a str>,
    expected: Option<&'a str>,
}
pub struct Chat<'a> {
    ai: &'a AiClient<'a>,
    project: &'a str,
    session: &'a str,
}

impl RuntimeClient {
    pub fn ai<'a>(&'a self, code: Option<&'a str>) -> AiClient<'a> {
        AiClient {
            client: self,
            code,
            expected: None,
        }
    }
}
impl<'a> AiClient<'a> {
    pub fn expect_endpoint(mut self, id: &'a str) -> Self {
        self.expected = Some(id);
        self
    }
    pub fn session<'b>(&'b self, project: &'b str, session: &'b str) -> Chat<'b> {
        Chat {
            ai: self,
            project,
            session,
        }
    }
    async fn call<T: DeserializeOwned>(&self, method: &str, mut params: Value) -> Result<T> {
        let target = crate::ai_subscription::Target::new(self.code, self.expected);
        if let Some(connection) = self.client.connections.current(&target).await {
            return Ok(serde_json::from_value(
                connection.call(method, params).await?,
            )?);
        }
        if let Some(code) = self.code {
            params["device_code"] = json!(code);
        }
        if let Some(id) = self.expected {
            params["expected_endpoint_id"] = json!(id);
        }
        self.client.request(method, params).await
    }
    pub async fn models(&self, provider: Provider, refresh: bool) -> Result<ModelList> {
        self.call("ai.models", json!({"provider":provider,"refresh":refresh}))
            .await
    }
    pub async fn providers(&self) -> Result<Vec<ProviderInfo>> {
        self.call("ai.providers", json!({})).await
    }
}
impl Chat<'_> {
    pub async fn subscribe(&self, after_seq: u64) -> Result<crate::AiSubscription> {
        crate::AiSubscription::new(
            self.ai.client.clone(),
            crate::ai_subscription::Target::new(self.ai.code, self.ai.expected),
            self.project,
            self.session,
            after_seq,
        )
        .await
    }
    async fn call<T: DeserializeOwned>(&self, method: &str, mut params: Value) -> Result<T> {
        params["project_id"] = json!(self.project);
        params["session_id"] = json!(self.session);
        self.ai.call(method, params).await
    }
    pub async fn configure(&self, patch: ConfigPatch) -> Result<AiConfig> {
        self.call("ai.configure", json!(patch)).await
    }
    pub async fn send(&self, text: &str, options: SendOptions) -> Result<Turn> {
        let mut params = json!(options);
        params["text"] = json!(text);
        self.call("ai.send", params).await
    }
    pub async fn events(&self, after_seq: u64, wait_ms: u64) -> Result<EventPage> {
        self.events_page(after_seq, wait_ms, 100).await
    }
    pub async fn events_page(
        &self,
        after_seq: u64,
        wait_ms: u64,
        limit: usize,
    ) -> Result<EventPage> {
        self.call(
            "ai.events",
            json!({"after_seq":after_seq,"wait_ms":wait_ms,"limit":limit}),
        )
        .await
    }
    pub async fn status(&self) -> Result<AiStatus> {
        self.call("ai.status", json!({})).await
    }
    pub async fn cancel(&self, id: &Uuid) -> Result<Turn> {
        self.call("ai.cancel", json!({"turn_id":id})).await
    }
}
