use super::*;
use provider::{Wire, map_error};
use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::{
    sync::{OnceCell, mpsc, oneshot},
    time::timeout,
};

// The Host fixes the local OS account, environment and startup flags. Remote
// isolation launchers may derive their sandbox from the process working directory.
#[derive(Hash, Eq, PartialEq, Clone)]
struct Key {
    executable: PathBuf,
    peer: Peer,
    remote_root: Option<PathBuf>,
}

type Entry = Arc<OnceCell<Arc<Instance>>>;
#[derive(Default)]
pub(super) struct Pool {
    entries: Mutex<HashMap<Key, Entry>>,
    tasks: Mutex<tokio::task::JoinSet<()>>,
}
impl Pool {
    pub async fn get(
        &self,
        exe: &Path,
        remote: &Peer,
        root: Option<&str>,
    ) -> Result<Arc<Instance>> {
        let key = Key {
            executable: exe.into(),
            peer: remote.clone(),
            remote_root: remote.as_ref().and(root).map(PathBuf::from),
        };
        let cell = {
            let mut entries = self.entries.lock().map_err(|_| failed())?;
            entries.retain(|_, cell| {
                cell.get().map_or_else(
                    || Arc::strong_count(cell) > 1,
                    |i| !i.tx.is_closed() && !i.stop.is_cancelled(),
                )
            });
            if entries.len() >= 4 && !entries.contains_key(&key) {
                let idle = entries
                    .iter()
                    .filter_map(|(k, c)| {
                        let i = c.get()?;
                        (Arc::strong_count(c) == 1 && Arc::strong_count(i) == 1)
                            .then(|| (k.clone(), i.last.load(Ordering::Relaxed)))
                    })
                    .min_by_key(|(_, last)| *last)
                    .ok_or_else(busy)?
                    .0;
                entries.remove(&idle);
            }
            entries.entry(key.clone()).or_default().clone()
        };
        cell.get_or_try_init(|| self.start(&key)).await.cloned()
    }
    async fn start(&self, key: &Key) -> Result<Arc<Instance>> {
        let mut cmd = process::command(&key.executable);
        if let Some(root) = &key.remote_root
            && !root.as_os_str().is_empty()
        {
            cmd.current_dir(root);
        }
        codex::configure(&mut cmd);
        let mut child = cmd.spawn().map_err(|_| error("provider_unavailable"))?;
        let group = process::Group::attach(&child)?;
        let mut io = Wire::new(&mut child)?;
        codex::initialize(&mut io).await?;
        let (tx, rx) = mpsc::channel(32);
        let routes = Arc::new(Mutex::new(HashMap::new()));
        let stop = CancellationToken::new();
        let instance = Arc::new(Instance {
            tx,
            stop: stop.clone(),
            routes: routes.clone(),
            loaded: Default::default(),
            last: AtomicU64::new(0),
        });
        let mut tasks = self.tasks.lock().map_err(|_| failed())?;
        while tasks.try_join_next().is_some() {}
        let weak = Arc::downgrade(&instance);
        tasks.spawn(async move {
            tokio::select! {
                _=stop.cancelled()=>{},
                _=dispatch(io,rx,&routes,weak)=>{},
            }
            stop.cancel();
            if let Ok(mut map) = routes.lock() {
                map.clear();
            }
            drop(group);
            let _ = child.kill().await;
        });
        Ok(instance)
    }
    pub async fn drain(&self) {
        self.entries.lock().unwrap().clear();
        let mut tasks = std::mem::take(&mut *self.tasks.lock().unwrap());
        while tasks.join_next().await.is_some() {}
    }
}
type Routes = Mutex<HashMap<String, mpsc::Sender<Value>>>;
struct Request {
    method: &'static str,
    params: Value,
    reply: oneshot::Sender<Result<Value>>,
}
pub(super) struct Instance {
    tx: mpsc::Sender<Request>,
    pub stop: CancellationToken,
    routes: Arc<Routes>,
    pub loaded: Mutex<HashMap<String, Loaded>>,
    last: AtomicU64,
}
pub(super) struct Loaded {
    pub root: String,
    pub model: Value,
    pub effort: Value,
}
impl Drop for Instance {
    fn drop(&mut self) {
        self.stop.cancel()
    }
}

pub(super) struct Route<'a> {
    instance: &'a Instance,
    id: String,
    pub rx: mpsc::Receiver<Value>,
}
impl Drop for Route<'_> {
    fn drop(&mut self) {
        if let Ok(mut map) = self.instance.routes.lock() {
            map.remove(&self.id);
        }
    }
}
impl Instance {
    pub fn route(&self, id: &str) -> Result<Route<'_>> {
        let (tx, rx) = mpsc::channel(256);
        let mut map = self.routes.lock().map_err(|_| failed())?;
        if map.contains_key(id) {
            return Err(busy());
        }
        map.insert(id.into(), tx);
        Ok(Route {
            instance: self,
            id: id.into(),
            rx,
        })
    }
    pub async fn call(&self, method: &'static str, params: Value) -> Result<Value> {
        let (reply, rx) = oneshot::channel();
        self.last.store(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            Ordering::Relaxed,
        );
        self.tx
            .send(Request {
                method,
                params,
                reply,
            })
            .await
            .map_err(|_| failed())?;
        timeout(Duration::from_secs(40), rx)
            .await
            .map_err(|_| {
                self.stop.cancel();
                failed()
            })?
            .map_err(|_| failed())?
    }
}
async fn dispatch(
    mut io: Wire,
    mut requests: mpsc::Receiver<Request>,
    routes: &Routes,
    owner: std::sync::Weak<Instance>,
) -> Result<()> {
    let mut pending = HashMap::<u64, Request>::new();
    let mut id = 1u64;
    let idle = Duration::from_secs(15 * 60);
    let timer = tokio::time::sleep(idle);
    tokio::pin!(timer);
    loop {
        tokio::select! {
            _=&mut timer=>{
                timer.as_mut().reset(tokio::time::Instant::now()+idle);
                // Strong handles belong to the pool and in-flight callers. Drain
                // only when no caller can have selected an already loaded thread.
                let ids=if let Some(instance)=owner.upgrade(){
                    let mut loaded=instance.loaded.lock().map_err(|_|failed())?;
                    if Arc::strong_count(&instance)==2 && pending.is_empty(){
                        loaded.drain().map(|(key,_)|key).collect::<Vec<_>>()
                    }else{vec![]}
                }else{return Ok(())};
                for tid in ids{
                    id+=1;
                    let frame=json!({"id":id,"method":"thread/unsubscribe","params":{"threadId":tid}});
                    timeout(Duration::from_secs(10),io.write(frame)).await.map_err(|_|failed())??;
                }
            }
            request=requests.recv()=>{
                timer.as_mut().reset(tokio::time::Instant::now()+idle);
                let request=request.ok_or_else(failed)?;
                pending.retain(|_,r|!r.reply.is_closed());
                id+=1;
                let frame=json!({"id":id,"method":request.method,"params":request.params});
                pending.insert(id,request);
                timeout(Duration::from_secs(10),io.write(frame)).await.map_err(|_|failed())??;
            }
            message=io.next()=>{
                let msg=message?;
                if msg.get("method").is_none(){
                    if let Some(req)=msg["id"].as_u64().and_then(|id|pending.remove(&id)){
                        let result=if let Some(e)=msg.get("error"){Err(map_error(e,req.method=="thread/resume"))}
                        else{msg.get("result").cloned().ok_or_else(failed)};
                        let _=req.reply.send(result);
                    }
                    continue
                }
                if let Some(id)=msg.get("id"){
                    timeout(Duration::from_secs(10),io.write(json!({"id":id,"error":{"code":-32601,"message":"Interactive requests disabled"}}))).await.map_err(|_|failed())??;
                }
                if let Some(tid)=msg["params"]["threadId"].as_str().map(str::to_owned){
                    if msg["method"]=="thread/closed" && let Some(instance)=owner.upgrade(){
                        instance.loaded.lock().map_err(|_|failed())?.remove(&tid);
                    }
                    let mut map=routes.lock().map_err(|_|failed())?;
                    if let Some(tx)=map.get(&tid) && tx.try_send(msg).is_err(){
                        // Fail this consumer explicitly rather than losing a delta.
                        map.remove(&tid);
                    }
                }
            }
        }
    }
}
