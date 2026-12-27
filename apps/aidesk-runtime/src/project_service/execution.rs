use super::*;

pub(crate) struct SessionContext {
    pub root: String,
    pub provider: Option<String>,
    pub resume: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}
pub(crate) struct SessionLease {
    owner: Arc<ProjectService>,
    session: String,
}
impl Drop for SessionLease {
    fn drop(&mut self) {
        if let Ok(mut active) = self.owner.active.lock() {
            active.remove(&self.session);
        }
    }
}

impl ProjectService {
    pub(crate) fn context(&self, p: &str, s: &str) -> Result<SessionContext> {
        let ctx =
            self.with_db(|db| {
                db.query_row(
                "SELECT p.path,s.provider,s.resume_id,s.model,s.reasoning_effort FROM ai_sessions s
                 JOIN projects p ON p.id=s.project_id
                 WHERE p.id=? AND s.id=? AND p.hidden=0 AND s.hidden=0",
                params![p, s],
                |r| {
                    Ok(SessionContext {
                        root: r.get(0)?,
                        provider: r.get(1)?,
                        resume: r.get(2)?, model:r.get(3)?, reasoning_effort:r.get(4)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(missing)
            })?;
        if directory(&ctx.root)? != ctx.root {
            return Err(unavailable());
        }
        Ok(ctx)
    }

    pub(crate) fn configure_session(
        &self,
        p: &str,
        s: &str,
        config: &crate::AiConfig,
    ) -> Result<()> {
        self.with_db(|db| {
            get_project(db,p)?;
            if db.execute("UPDATE ai_sessions SET model=?,reasoning_effort=? WHERE project_id=? AND id=? AND hidden=0",
                params![config.model,config.reasoning_effort,p,s])? != 1 {return Err(missing())}
            Ok(())
        })
    }

    // Removal checks the same registry under the same database lock.
    pub(crate) fn acquire_session(
        self: &Arc<Self>,
        p: &str,
        s: &str,
        provider: &str,
    ) -> Result<SessionLease> {
        self.with_db(|db| {
            let mut active = self.active.lock().map_err(|_| storage_error())?;
            if active.contains_key(s) {
                return Err(ApiError::new("busy", "AI session is running"));
            }
            get_project(db, p)?;
            if db.execute(
                "UPDATE ai_sessions SET provider=?1 WHERE project_id=?2 AND id=?3
                AND hidden=0 AND (provider IS NULL OR provider=?1)",
                params![provider, p, s],
            )? != 1
            {
                return Err(missing());
            }
            active.insert(s.into(), p.into());
            Ok(SessionLease {
                owner: self.clone(),
                session: s.into(),
            })
        })
    }

    pub(crate) fn touch_session(&self, s: &str) -> Result<()> {
        self.with_db(|db| {
            db.execute(
                "UPDATE ai_sessions SET updated_at=?1,
                activity_order=(SELECT coalesce(max(activity_order),0)+1 FROM ai_sessions
                    WHERE project_id=(SELECT project_id FROM ai_sessions WHERE id=?2))
                WHERE id=?2",
                params![now(), s],
            )?;
            Ok(())
        })
    }

    pub(crate) fn ensure_transcript(&self, root: &str, s: &str) -> Result<PathBuf> {
        storage::create_transcript(root, s)
    }
}

impl SessionLease {
    pub(crate) fn bind(&self, resume: &str) -> Result<()> {
        self.owner.with_db(|db| {
            if db.execute(
                "UPDATE ai_sessions SET resume_id=?1 WHERE id=?2
                AND (resume_id IS NULL OR resume_id=?1)",
                params![resume, self.session],
            )? != 1
            {
                return Err(ApiError::new(
                    "resume_unavailable",
                    "Native session identity changed",
                ));
            }
            Ok(())
        })
    }
}
