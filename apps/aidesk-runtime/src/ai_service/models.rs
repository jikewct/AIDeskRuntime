use super::*;
use crate::ModelList;
use std::{path::PathBuf, time::Instant};

type CacheKey = (Provider, Peer, PathBuf);

// A Host runs under one OS identity. Remote launchers have separate credentials.
#[derive(Default)]
pub(super) struct Cache(Mutex<HashMap<CacheKey, (Instant, ModelList)>>);
impl Cache {
    fn get(&self, kind: Provider, remote: &Peer, path: PathBuf) -> Result<Option<ModelList>> {
        let mut cache = self.0.lock().map_err(|_| failed())?;
        cache.retain(|_, (time, _)| time.elapsed() < Duration::from_secs(300));
        Ok(cache
            .get(&(kind, remote.clone(), path))
            .map(|(_, list)| list.clone()))
    }
    pub async fn list(
        &self,
        service: &AIService,
        kind: Provider,
        remote: Peer,
        refresh: bool,
    ) -> Result<ModelList> {
        let path = provider::resolve(kind, service.access(&remote))?;
        if !refresh && let Some(mut list) = self.get(kind, &remote, path.clone())? {
            list.cached = true;
            return Ok(list);
        }
        let _permit = service.permits.try_acquire().map_err(|_| busy())?;
        let query = async {
            match kind {
                Provider::Codex => {
                    let instance = service.pool.get(&path, &remote, None).await?;
                    Ok::<_, ApiError>((codex::models(&instance).await?, "provider"))
                }
                Provider::ClaudeCode => Ok(claude_code::models(&path).await),
            }
        };
        let (models, source) = tokio::select! {
            _=service.shutdown.cancelled()=>return Err(busy()),
            result=tokio::time::timeout(Duration::from_secs(10),query)=>result.map_err(|_|failed())??,
        };
        let list = ModelList {
            provider: kind,
            models,
            source: source.into(),
            cached: false,
        };
        self.0
            .lock()
            .map_err(|_| failed())?
            .insert((kind, remote, path), (Instant::now(), list.clone()));
        Ok(list)
    }
}
impl AIService {
    pub(super) fn merge(
        &self,
        ctx: &SessionContext,
        kind: Option<Provider>,
        remote: &Peer,
        model: Option<Option<String>>,
        effort: Option<Option<String>>,
    ) -> Result<AiConfig> {
        let model = model.unwrap_or_else(|| ctx.model.clone());
        let changed = model != ctx.model;
        let mut reasoning_effort = effort
            .clone()
            .unwrap_or_else(|| ctx.reasoning_effort.clone());
        validate_config(model.as_deref(), reasoning_effort.as_deref())?;
        if let Some(e) = &reasoning_effort {
            let list = kind
                .and_then(|k| {
                    provider::resolve(k, self.access(remote))
                        .ok()
                        .map(|path| (k, path))
                })
                .map(|(k, path)| self.models.get(k, remote, path))
                .transpose()?
                .flatten();
            let known = list
                .as_ref()
                .and_then(|list| list.models.iter().find(|m| Some(&m.id) == model.as_ref()));
            let compatible = known.map(|m| m.reasoning_efforts.contains(e));
            if changed && effort.is_none() && compatible != Some(true) {
                reasoning_effort = None;
            } else if compatible == Some(false)
                && list.as_ref().is_some_and(|l| l.source == "provider")
            {
                return Err(invalid());
            }
        }
        Ok(AiConfig {
            model,
            reasoning_effort,
        })
    }
}
