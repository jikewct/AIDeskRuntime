CREATE TABLE projects (
    id TEXT PRIMARY KEY NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    last_opened_at INTEGER NOT NULL,
    hidden INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0,1)),
    open_order INTEGER NOT NULL
);
CREATE INDEX projects_recent ON projects(hidden, open_order DESC);

CREATE TABLE ai_sessions (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES projects(id),
    title TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    hidden INTEGER NOT NULL DEFAULT 0 CHECK (hidden IN (0,1)),
    provider TEXT,
    resume_id TEXT,
    model TEXT,
    reasoning_effort TEXT,
    activity_order INTEGER NOT NULL
);
CREATE INDEX sessions_recent ON ai_sessions(project_id, hidden, activity_order DESC);
PRAGMA user_version = 2;
