//! A shared duplex connection per target. Only subscriptions are replayed.
use crate::{
    AiEvent, AiStatus, RemoteError, RuntimeClient,
    ai_transport::{read, write},
    ipc,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};
use uuid::Uuid;

#[derive(Clone, Hash, Eq, PartialEq)]
pub(crate) struct Target(Option<String>, Option<String>);
impl Target {
    pub fn new(code: Option<&str>, expected: Option<&str>) -> Self {
        Self(code.map(String::from), expected.map(String::from))
    }
}
type Slot = tokio::sync::Mutex<Weak<Connection>>;
#[derive(Clone, Default)]
pub(crate) struct Connections(Arc<Mutex<HashMap<Target, Arc<Slot>>>>);
impl Connections {
    fn slot(&self, target: &Target) -> Arc<Slot> {
        let mut slots = self.0.lock().unwrap();
        slots.retain(|_, s| {
            Arc::strong_count(s) > 1 || s.try_lock().map_or(true, |w| w.strong_count() > 0)
        });
        slots.entry(target.clone()).or_default().clone()
    }
    pub async fn current(&self, target: &Target) -> Option<Arc<Connection>> {
        self.slot(target)
            .lock()
            .await
            .upgrade()
            .filter(|c| !c.out.is_closed())
    }
    async fn connect(&self, client: &RuntimeClient, target: &Target) -> Result<Arc<Connection>> {
        let slot = self.slot(target);
        let mut guard = slot.lock().await;
        if let Some(connection) = guard.upgrade().filter(|c| !c.out.is_closed()) {
            return Ok(connection);
        }
        let c = timeout(Duration::from_secs(35), Connection::open(client, target)).await??;
        *guard = Arc::downgrade(&c);
        Ok(c)
    }
}
#[derive(Default)]
struct Routes {
    pending: HashMap<String, oneshot::Sender<Value>>,
    feeds: HashMap<String, mpsc::Sender<Value>>,
}
pub(crate) struct Connection {
    endpoint: Option<String>,
    out: mpsc::Sender<Value>,
    routes: Arc<Mutex<Routes>>,
}
fn decode(frame: &Value) -> Result<Value> {
    if let Some(e) = frame.get("error") {
        return Err(serde_json::from_value::<RemoteError>(e.clone())?.into());
    }
    frame.get("result").cloned().context("missing AI response")
}
fn unsubscribe(id: &str) -> Value {
    json!({"type":"request","id":Uuid::new_v4(),"method":"ai.unsubscribe","params":{"subscription_id":id}})
}
impl Connection {
    async fn open(client: &RuntimeClient, target: &Target) -> Result<Arc<Self>> {
        let ipc = ipc::Client::discover(&client.identity().key_path)?;
        ensure!(
            ipc.endpoint_id() == client.identity().endpoint_id,
            "Runtime identity changed"
        );
        let mut tcp = ipc.stream().await?;
        let mut params = json!({"protocol":1});
        if let Some(code) = &target.0 {
            params["device_code"] = json!(code)
        }
        if let Some(expected) = &target.1 {
            params["expected_endpoint_id"] = json!(expected)
        }
        write(
            &mut tcp,
            &json!({"version":1,"id":"open","method":"ai.connect","params":params}),
            65536,
        )
        .await?;
        let hello = read(&mut tcp, ipc::LIMIT).await?;
        ensure!(
            hello["id"] == "open" && decode(&hello)?["protocol"] == 1,
            "unsupported AI transport"
        );
        let endpoint = hello["result"]["endpoint_id"].as_str().map(String::from);
        ensure!(
            target.0.is_none() || endpoint.is_some(),
            "missing remote identity"
        );
        let (out, mut rx) = mpsc::channel(64);
        let routes = Arc::new(Mutex::new(Routes::default()));
        let connection = Arc::new(Self {
            endpoint,
            out,
            routes: routes.clone(),
        });
        let weak = Arc::downgrade(&connection);
        tokio::spawn(async move {
            let (mut reader, mut writer) = tcp.into_split();
            let send = async {
                let mut tick = tokio::time::interval(Duration::from_secs(15));
                loop {
                    let msg = tokio::select! {
                        _=tick.tick()=>json!({"type":"ping"}),
                        msg=rx.recv()=>match msg{Some(m)=>m,None=>return Ok::<(),anyhow::Error>(())}
                    };
                    write(&mut writer, &msg, 65536).await?;
                }
            };
            let receive = async {
                while let Ok(Ok(msg)) =
                    timeout(Duration::from_secs(45), read(&mut reader, ipc::LIMIT)).await
                {
                    let mut routes = routes.lock().unwrap();
                    if let Some(tx) = msg["id"].as_str().and_then(|id| routes.pending.remove(id)) {
                        let _ = tx.send(msg);
                    } else if let Some(id) = msg["subscription_id"].as_str().map(str::to_owned)
                        && let Some(feed) = routes.feeds.get(&id)
                        && feed.try_send(msg).is_err()
                    {
                        // A slow consumer resumes from its own processed cursor.
                        routes.feeds.remove(&id);
                        if let Some(c) = weak.upgrade() {
                            let _ = c.out.try_send(unsubscribe(&id));
                        }
                    }
                }
            };
            tokio::select! {_=send=>{},_=receive=>{}}
            rx.close();
            *routes.lock().unwrap() = Routes::default();
        });
        Ok(connection)
    }
    async fn request(&self, id: &str, method: &str, params: Value) -> Result<Value> {
        let msg = json!({"type":"request","id":id,"method":method,"params":params});
        ensure!(
            serde_json::to_vec(&msg)?.len() <= 65536,
            "AI request too large"
        );
        let (tx, rx) = oneshot::channel();
        {
            let mut routes = self.routes.lock().unwrap();
            routes.pending.retain(|_, tx| !tx.is_closed());
            routes.pending.insert(id.to_owned(), tx);
        }
        self.out.send(msg).await.context("AI stream disconnected")?;
        let reply = timeout(Duration::from_secs(60), rx).await??;
        decode(&reply)
    }
    pub async fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.request(&Uuid::new_v4().to_string(), method, params)
            .await
    }
}

struct Feed {
    connection: Arc<Connection>,
    id: String,
    rx: mpsc::Receiver<Value>,
}
impl Drop for Feed {
    fn drop(&mut self) {
        if self
            .connection
            .routes
            .lock()
            .unwrap()
            .feeds
            .remove(&self.id)
            .is_none()
        {
            return;
        }
        let _ = self.connection.out.try_send(unsubscribe(&self.id));
    }
}
pub enum AiStreamEvent {
    Status(AiStatus),
    Event(AiEvent),
}
pub struct AiSubscription {
    client: RuntimeClient,
    target: Target,
    project: String,
    session: String,
    cursor: u64,
    feed: Option<Feed>,
    snapshot: Option<AiStatus>,
    pinned: Option<String>,
}
impl AiSubscription {
    pub(crate) async fn new(
        client: RuntimeClient,
        target: Target,
        project: &str,
        session: &str,
        cursor: u64,
    ) -> Result<Self> {
        let mut sub = Self {
            client,
            target,
            project: project.into(),
            session: session.into(),
            cursor,
            feed: None,
            snapshot: None,
            pinned: None,
        };
        sub.attach().await?;
        Ok(sub)
    }
    async fn attach(&mut self) -> Result<()> {
        let connection = self
            .client
            .connections
            .connect(&self.client, &self.target)
            .await?;
        if self.pinned.is_some() && self.pinned != connection.endpoint {
            return Err(RemoteError {
                code: "conflict".into(),
                message: "Device identity changed".into(),
                status: None,
            }
            .into());
        }
        self.pinned = connection.endpoint.clone();
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = mpsc::channel(256);
        connection
            .routes
            .lock()
            .unwrap()
            .feeds
            .insert(id.clone(), tx);
        let feed = Feed { connection, id, rx };
        let status=feed.connection.request(&feed.id,"ai.subscribe",json!({"project_id":self.project,"session_id":self.session,"after_seq":self.cursor})).await?;
        self.snapshot = Some(serde_json::from_value(status)?);
        self.feed = Some(feed);
        Ok(())
    }
    pub async fn next(&mut self) -> Result<AiStreamEvent> {
        let mut delay = 1;
        loop {
            if let Some(status) = self.snapshot.take() {
                return Ok(AiStreamEvent::Status(status));
            }
            if let Some(feed) = &mut self.feed {
                if let Some(msg) = feed.rx.recv().await {
                    match msg["type"].as_str() {
                        Some("event") => {
                            let event: AiEvent = serde_json::from_value(msg["event"].clone())?;
                            if event.seq <= self.cursor {
                                continue;
                            }
                            ensure!(
                                self.cursor.checked_add(1) == Some(event.seq),
                                "AI event gap"
                            );
                            self.cursor = event.seq;
                            return Ok(AiStreamEvent::Event(event));
                        }
                        Some("status") => {
                            return Ok(AiStreamEvent::Status(serde_json::from_value(
                                msg["status"].clone(),
                            )?));
                        }
                        Some("error") => {
                            return Err(serde_json::from_value::<RemoteError>(
                                msg["error"].clone(),
                            )?
                            .into());
                        }
                        _ => anyhow::bail!("unexpected AI frame"),
                    }
                }
                self.feed = None;
            }
            tokio::time::sleep(Duration::from_secs(delay)).await;
            if let Err(err) = self.attach().await {
                if err
                    .downcast_ref::<RemoteError>()
                    .is_some_and(|e| !matches!(e.code.as_str(), "network_error" | "busy"))
                {
                    return Err(err);
                }
                delay = (delay * 2).min(30);
            }
        }
    }
    /// Receive journal events only. Use next() to also observe state changes.
    pub async fn recv(&mut self) -> Result<Option<AiEvent>> {
        loop {
            if let AiStreamEvent::Event(event) = self.next().await? {
                return Ok(Some(event));
            }
        }
    }
    pub async fn unsubscribe(mut self) -> Result<()> {
        if let Some(feed) = self.feed.take() {
            feed.connection
                .routes
                .lock()
                .unwrap()
                .feeds
                .remove(&feed.id);
            feed.connection
                .call("ai.unsubscribe", json!({"subscription_id":feed.id}))
                .await?;
        }
        Ok(())
    }
}
