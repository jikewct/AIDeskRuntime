use crate::{AiSession, Project, RuntimeClient};
use anyhow::Result;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

pub struct ProjectClient<'a> {
    client: &'a RuntimeClient,
    code: Option<&'a str>,
    expected: Option<&'a str>,
}
impl RuntimeClient {
    pub fn projects<'a>(&'a self, device_code: Option<&'a str>) -> ProjectClient<'a> {
        ProjectClient {
            client: self,
            code: device_code,
            expected: None,
        }
    }
}
impl<'a> ProjectClient<'a> {
    /// Pin a restored remote selection to the endpoint previously displayed.
    pub fn expect_endpoint(mut self, id: &'a str) -> Self {
        self.expected = Some(id);
        self
    }
    async fn call<T: DeserializeOwned>(&self, method: &str, mut params: Value) -> Result<T> {
        if let Some(code) = self.code {
            params["device_code"] = json!(code);
        }
        if let Some(id) = self.expected {
            params["expected_endpoint_id"] = json!(id);
        }
        self.client.request(method, params).await
    }
    pub async fn open(&self, path: &str) -> Result<Project> {
        self.call("project.open", json!({"path":path})).await
    }
    pub async fn list(&self) -> Result<Vec<Project>> {
        self.call("project.list", json!({})).await
    }
    pub async fn get(&self, project_id: &str) -> Result<Project> {
        self.call("project.get", json!({"project_id":project_id}))
            .await
    }
    pub async fn rename(&self, project_id: &str, name: &str) -> Result<Project> {
        self.call(
            "project.rename",
            json!({"project_id":project_id,"name":name}),
        )
        .await
    }
    pub async fn remove(&self, project_id: &str) -> Result<()> {
        self.call("project.remove", json!({"project_id":project_id}))
            .await
    }
    pub async fn create_session(&self, project_id: &str, title: Option<&str>) -> Result<AiSession> {
        self.call(
            "project.session.create",
            json!({"project_id":project_id,"title":title}),
        )
        .await
    }
    pub async fn list_sessions(&self, project_id: &str) -> Result<Vec<AiSession>> {
        self.call("project.session.list", json!({"project_id":project_id}))
            .await
    }
    pub async fn get_session(&self, project_id: &str, session_id: &str) -> Result<AiSession> {
        self.call(
            "project.session.get",
            json!({"project_id":project_id,"session_id":session_id}),
        )
        .await
    }
    pub async fn rename_session(
        &self,
        project_id: &str,
        session_id: &str,
        title: &str,
    ) -> Result<AiSession> {
        self.call(
            "project.session.rename",
            json!({"project_id":project_id,"session_id":session_id,"title":title}),
        )
        .await
    }
    pub async fn remove_session(&self, project_id: &str, session_id: &str) -> Result<()> {
        self.call(
            "project.session.remove",
            json!({"project_id":project_id,"session_id":session_id}),
        )
        .await
    }
}
