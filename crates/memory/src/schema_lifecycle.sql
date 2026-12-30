CREATE TABLE IF NOT EXISTS memory_vitality(
 id INTEGER PRIMARY KEY,
 memory_id INTEGER NOT NULL REFERENCES memory,
 surface TEXT NOT NULL,
 head_commit TEXT,
 task_sha256 TEXT NOT NULL,
 served_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS memory_vitality_memory ON memory_vitality(memory_id, served_at);
CREATE TABLE IF NOT EXISTS memory_lifecycle(
 memory_id INTEGER PRIMARY KEY REFERENCES memory,
 health TEXT NOT NULL,
 vitality TEXT NOT NULL,
 drift TEXT NOT NULL DEFAULT 'current',
 conflict INTEGER NOT NULL DEFAULT 0,
 serve_count INTEGER NOT NULL DEFAULT 0,
 last_served_at INTEGER,
 demotion INTEGER NOT NULL DEFAULT 0,
 reasons TEXT NOT NULL DEFAULT '[]',
 evidence TEXT NOT NULL DEFAULT '{}',
 updated_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS memory_lifecycle_review(
 id INTEGER PRIMARY KEY,
 memory_id INTEGER NOT NULL REFERENCES memory,
 fingerprint TEXT NOT NULL,
 reason TEXT NOT NULL,
 evidence TEXT NOT NULL,
 state TEXT NOT NULL DEFAULT 'pending',
 created_at INTEGER NOT NULL,
 updated_at INTEGER NOT NULL,
 UNIQUE(memory_id, fingerprint));
CREATE INDEX IF NOT EXISTS memory_lifecycle_review_state
 ON memory_lifecycle_review(state, memory_id);

-- Explicit opt-in only. Existing records remain private to the authoring path.
CREATE TABLE IF NOT EXISTS repository_memory(
 memory_id INTEGER PRIMARY KEY REFERENCES memory ON DELETE CASCADE,
 repository_key TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS by_repository ON repository_memory(repository_key);

-- Pair decisions are local to a project and to two reviewed revisions.
CREATE TABLE IF NOT EXISTS memory_comparison(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL,
 lhs INTEGER NOT NULL REFERENCES memory, rhs INTEGER NOT NULL REFERENCES memory,
 revision TEXT NOT NULL, relation TEXT NOT NULL,
 state TEXT NOT NULL CHECK(state IN ('pending','dismissed','resolved')),
 updated_at INTEGER NOT NULL, CHECK(lhs<rhs), UNIQUE(project,lhs,rhs,revision));
CREATE INDEX IF NOT EXISTS comparison_lhs ON memory_comparison(project,state,lhs);
CREATE INDEX IF NOT EXISTS comparison_rhs ON memory_comparison(project,state,rhs);
