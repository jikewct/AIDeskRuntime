mod execution;
mod storage;
use crate::runtime_api::ApiError;
pub(crate) use execution::{SessionContext, SessionLease};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, ApiError>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    pub last_opened_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiSession {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub updated_at: u64,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "method", content = "params", deny_unknown_fields)]
pub(crate) enum Operation {
    #[serde(rename = "project.open")]
    Open { path: String },
    #[serde(rename = "project.list")]
    List {},
    #[serde(rename = "project.get")]
    Get { project_id: String },
    #[serde(rename = "project.rename")]
    Rename { project_id: String, name: String },
    #[serde(rename = "project.remove")]
    Remove { project_id: String },
    #[serde(rename = "project.session.create")]
    CreateSession {
        project_id: String,
        title: Option<String>,
    },
    #[serde(rename = "project.session.list")]
    ListSessions { project_id: String },
    #[serde(rename = "project.session.get")]
    GetSession {
        project_id: String,
        session_id: String,
    },
    #[serde(rename = "project.session.rename")]
    RenameSession {
        project_id: String,
        session_id: String,
        title: String,
    },
    #[serde(rename = "project.session.remove")]
    RemoveSession {
        project_id: String,
        session_id: String,
    },
}

fn storage_error() -> ApiError {
    ApiError::new(
        "project_store_error",
        "Cannot read or write the project index",
    )
}
fn missing() -> ApiError {
    ApiError::new("not_found", "Project or AI session not found")
}
fn unavailable() -> ApiError {
    ApiError::new("path_unavailable", "Project directory is unavailable")
}
fn invalid() -> ApiError {
    ApiError::new("invalid_params", "Invalid project parameters")
}
fn label(value: String) -> Result<String> {
    let s = value.trim();
    if s.is_empty() || s.len() > 1024 || s.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok(s.to_owned())
}
fn id() -> Result<String> {
    let mut buf = [0; 16];
    getrandom::fill(&mut buf).map_err(|_| storage_error())?;
    let bytes = u128::from_be_bytes(buf);
    Ok(format!("{bytes:032x}"))
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn directory(path: &str) -> Result<String> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(invalid());
    }
    let real = fs::canonicalize(path).map_err(|_| unavailable())?;
    fs::read_dir(&real).map_err(|_| unavailable())?;
    real.into_os_string()
        .into_string()
        .map_err(|_| unavailable())
}

fn project(row: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        path: row.get(2)?,
        last_opened_at: row.get(3)?,
    })
}
fn session(row: &Row<'_>) -> rusqlite::Result<AiSession> {
    Ok(AiSession {
        id: row.get(0)?,
        project_id: row.get(1)?,
        title: row.get(2)?,
        updated_at: row.get(3)?,
        model: row.get(4)?,
        reasoning_effort: row.get(5)?,
    })
}

fn get_project(db: &Connection, id: &str) -> Result<Project> {
    db.query_row(
        "SELECT id,name,path,last_opened_at FROM projects WHERE id=? AND hidden=0",
        [id],
        project,
    )
    .optional()?
    .ok_or_else(missing)
}

fn apply(db: &mut Connection, op: Operation) -> Result<Value> {
    use Operation::*;
    match op {
        Open { path } => {
            let name = Path::new(&path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&path);
            // Preserve the display name and ID on reopen. Order also breaks ties within a second.
            let item = db.query_row(
                "INSERT INTO projects(id,name,path,last_opened_at,open_order)
                 VALUES(?,?,?,?,(SELECT coalesce(max(open_order),0)+1 FROM projects))
                 ON CONFLICT(path) DO UPDATE SET hidden=0,
                     last_opened_at=excluded.last_opened_at,open_order=excluded.open_order
                 RETURNING id,name,path,last_opened_at",
                params![id()?, name, path, now()],
                project,
            )?;
            Ok(json!(item))
        }
        List {} => {
            let mut stmt = db.prepare(
                "SELECT id,name,path,last_opened_at FROM projects
                 WHERE hidden=0 ORDER BY open_order DESC",
            )?;
            Ok(json!(
                stmt.query_map([], project)?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            ))
        }
        Get { project_id } => Ok(json!(get_project(db, &project_id)?)),
        Rename { project_id, name } => {
            let item = db
                .query_row(
                    "UPDATE projects SET name=? WHERE id=? AND hidden=0
                 RETURNING id,name,path,last_opened_at",
                    params![label(name)?, project_id],
                    project,
                )
                .optional()?
                .ok_or_else(missing)?;
            Ok(json!(item))
        }
        Remove { project_id } => {
            if db.execute(
                "UPDATE projects SET hidden=1 WHERE id=? AND hidden=0",
                [project_id],
            )? == 0
            {
                return Err(missing());
            }
            Ok(Value::Null)
        }
        CreateSession { project_id, title } => {
            let p = get_project(db, &project_id)?;
            if directory(&p.path)? != p.path {
                return Err(unavailable());
            }
            let item = AiSession {
                id: id()?,
                project_id,
                title: label(title.unwrap_or_else(|| "新会话".into()))?,
                updated_at: now(),
                model: None,
                reasoning_effort: None,
            };
            let tx = db.transaction()?;
            tx.execute(
                "INSERT INTO ai_sessions(id,project_id,title,updated_at,activity_order)
                 VALUES(?1,?2,?3,?4,(SELECT coalesce(max(activity_order),0)+1
                                     FROM ai_sessions WHERE project_id=?2))",
                params![item.id, item.project_id, item.title, item.updated_at],
            )?;
            let transcript = storage::create_transcript(&p.path, &item.id)?;
            if let Err(e) = tx.commit() {
                // This file was just created exclusively and has never been handed to a writer.
                let _ = fs::remove_file(transcript);
                return Err(e.into());
            }
            Ok(json!(item))
        }
        ListSessions { project_id } => {
            get_project(db, &project_id)?;
            let mut stmt = db.prepare(
                "SELECT id,project_id,title,updated_at,model,reasoning_effort FROM ai_sessions
                 WHERE project_id=? AND hidden=0 ORDER BY activity_order DESC",
            )?;
            Ok(json!(
                stmt.query_map([project_id], session)?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            ))
        }
        GetSession {
            project_id,
            session_id,
        } => {
            get_project(db, &project_id)?;
            let item = db
                .query_row(
                    "SELECT id,project_id,title,updated_at,model,reasoning_effort FROM ai_sessions
                 WHERE project_id=? AND id=? AND hidden=0",
                    params![project_id, session_id],
                    session,
                )
                .optional()?
                .ok_or_else(missing)?;
            Ok(json!(item))
        }
        RenameSession {
            project_id,
            session_id,
            title,
        } => {
            get_project(db, &project_id)?;
            let item = db.query_row(
                "UPDATE ai_sessions SET title=?1,updated_at=?2,
                 activity_order=(SELECT coalesce(max(activity_order),0)+1
                                 FROM ai_sessions WHERE project_id=?3)
                 WHERE project_id=?3 AND id=?4 AND hidden=0 RETURNING id,project_id,title,updated_at,model,reasoning_effort",
                params![label(title)?, now(), project_id, session_id],
                session,
            ).optional()?.ok_or_else(missing)?;
            Ok(json!(item))
        }
        RemoveSession {
            project_id,
            session_id,
        } => {
            get_project(db, &project_id)?;
            if db.execute(
                "UPDATE ai_sessions SET hidden=1 WHERE project_id=? AND id=? AND hidden=0",
                params![project_id, session_id],
            )? == 0
            {
                return Err(missing());
            }
            Ok(Value::Null)
        }
    }
}

pub(crate) struct ProjectService {
    active: Mutex<std::collections::HashMap<String, String>>,
    path: PathBuf,
    db: Mutex<Option<Connection>>,
}

impl ProjectService {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            active: Default::default(),
            db: Mutex::new(None),
        }
    }
    pub(crate) async fn execute(self: &Arc<Self>, op: Operation) -> Result<Value> {
        let service = self.clone();
        tokio::task::spawn_blocking(move || service.run(op))
            .await
            .map_err(|_| storage_error())?
    }
    fn run(&self, mut op: Operation) -> Result<Value> {
        use Operation::*;
        if let Open { path } = &mut op {
            *path = directory(path)?;
        }

        self.with_db(|db| {
            let occupied = match &op {
                Operation::Remove { project_id } => self
                    .active
                    .lock()
                    .map_err(|_| storage_error())?
                    .values()
                    .any(|p| p == project_id),
                Operation::RemoveSession {
                    project_id,
                    session_id,
                } => {
                    self.active
                        .lock()
                        .map_err(|_| storage_error())?
                        .get(session_id)
                        == Some(project_id)
                }
                _ => false,
            };
            if occupied {
                return Err(ApiError::new("busy", "AI session is running"));
            }
            apply(db, op)
        })
    }
    fn with_db<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut state = self.db.lock().map_err(|_| storage_error())?;
        if state.is_none() {
            *state = Some(storage::connect(&self.path)?);
        }
        f(state.as_mut().ok_or_else(storage_error)?)
    }
}
