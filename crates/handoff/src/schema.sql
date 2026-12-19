CREATE TABLE IF NOT EXISTS session_handoff(
    id INTEGER PRIMARY KEY,
    project TEXT NOT NULL,
    source_session_id TEXT NOT NULL,
    source_agent_id TEXT NOT NULL,
    target_constraints TEXT NOT NULL,
    objective TEXT NOT NULL,
    summary TEXT NOT NULL,
    decisions TEXT NOT NULL,
    pending_steps TEXT NOT NULL,
    blockers TEXT NOT NULL,
    changed_files TEXT NOT NULL,
    artifact_refs TEXT NOT NULL,
    source_sequence INTEGER NOT NULL CHECK(source_sequence >= 0),
    source_checkpoint TEXT,
    created_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'open'
        CHECK(status IN ('open','accepted','consumed','cancelled','expired')),
    accepted_at INTEGER,
    accepted_by TEXT,
    successor_session_id TEXT,
    idempotency_key TEXT,
    UNIQUE(project, idempotency_key)
);
CREATE INDEX IF NOT EXISTS session_handoff_project_status
    ON session_handoff(project, status, id DESC);
