PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS memory(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL, fingerprint TEXT NOT NULL,
 kind TEXT NOT NULL, content TEXT NOT NULL, topic TEXT, state TEXT NOT NULL DEFAULT 'pending',
 observed_at INTEGER NOT NULL, valid_from INTEGER, valid_until INTEGER, replaces INTEGER REFERENCES memory,
 UNIQUE(project,fingerprint));
CREATE INDEX IF NOT EXISTS topic ON memory(project,topic,state);
CREATE TABLE IF NOT EXISTS evidence(
 memory_id INTEGER NOT NULL REFERENCES memory, agent TEXT NOT NULL, path TEXT NOT NULL, position TEXT NOT NULL,
 role TEXT NOT NULL, event_time TEXT, hash TEXT NOT NULL, live INTEGER NOT NULL DEFAULT 1,
 PRIMARY KEY(memory_id,agent,path,position));
CREATE INDEX IF NOT EXISTS by_path ON evidence(path,agent,live);
CREATE INDEX IF NOT EXISTS evidence_memory_live ON evidence(memory_id,live);
CREATE TABLE IF NOT EXISTS checkpoint(
 project TEXT NOT NULL, agent TEXT NOT NULL, path TEXT NOT NULL,
 digest TEXT NOT NULL, offset INTEGER NOT NULL, workspace TEXT,
 PRIMARY KEY(project,agent,path));
CREATE TABLE IF NOT EXISTS audit(memory_id INTEGER REFERENCES memory, at INTEGER, actor TEXT, action TEXT);
CREATE INDEX IF NOT EXISTS history ON audit(memory_id);
CREATE VIRTUAL TABLE IF NOT EXISTS terms USING fts5(body);
CREATE TABLE IF NOT EXISTS support(
 summary INTEGER REFERENCES memory, observation INTEGER REFERENCES memory,
 PRIMARY KEY(summary, observation));
DROP VIEW IF EXISTS supported_memory;
CREATE VIEW supported_memory AS
 SELECT m.*,
 (SELECT count(*) FROM evidence e WHERE e.memory_id=m.id AND e.live)
 + (SELECT count(*) FROM support s WHERE s.summary=m.id) AS sources,
 (EXISTS (SELECT 1 FROM support s JOIN memory orig ON orig.id=s.observation
         WHERE s.summary=m.id AND (orig.state NOT IN ('active','pending')
           OR NOT EXISTS (SELECT 1 FROM evidence e WHERE e.memory_id=orig.id AND e.live)))
  OR (EXISTS (SELECT 1 FROM evidence d WHERE d.memory_id=m.id AND d.agent='distill' AND d.role='pattern' AND d.live)
      AND EXISTS (SELECT 1 FROM support s JOIN memory orig ON orig.id=s.observation
         WHERE s.summary=m.id AND (orig.state != 'active'
           OR NOT EXISTS (SELECT 1 FROM evidence e WHERE e.memory_id=orig.id AND e.live))))) AS missing_support
 FROM memory m;
CREATE TABLE IF NOT EXISTS model_cache(
 project TEXT NOT NULL, digest TEXT NOT NULL, response TEXT NOT NULL,
 PRIMARY KEY(project,digest));
CREATE TABLE IF NOT EXISTS brief_item(
 id INTEGER PRIMARY KEY REFERENCES memory, title TEXT NOT NULL, rank INTEGER,
 peer INTEGER REFERENCES memory, reason TEXT);
CREATE TABLE IF NOT EXISTS brief_run(
 project TEXT PRIMARY KEY, model TEXT NOT NULL, at INTEGER NOT NULL, report TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS workspace(
 id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, opened INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS recall_hint(
 memory_id INTEGER PRIMARY KEY REFERENCES memory, aliases TEXT NOT NULL DEFAULT '',
 feedback INTEGER NOT NULL DEFAULT 0 CHECK(feedback BETWEEN -1 AND 1));
CREATE TABLE IF NOT EXISTS personal_pin(memory_id INTEGER PRIMARY KEY REFERENCES memory);
CREATE TABLE IF NOT EXISTS saved_chat(
 id INTEGER PRIMARY KEY, workspace_id INTEGER NOT NULL, agent TEXT NOT NULL,
 at INTEGER NOT NULL, title TEXT NOT NULL, turns TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS embedding(
 memory_id INTEGER NOT NULL REFERENCES memory, model TEXT NOT NULL,
 backend TEXT NOT NULL DEFAULT 'llama.cpp',
 digest TEXT NOT NULL, vector BLOB NOT NULL,
 PRIMARY KEY(memory_id, backend));
CREATE TABLE IF NOT EXISTS memory_passage_embedding(
 memory_id INTEGER NOT NULL REFERENCES memory ON DELETE CASCADE,
 backend TEXT NOT NULL DEFAULT 'llama.cpp',
 start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL,
 digest TEXT NOT NULL, vector BLOB NOT NULL,
 PRIMARY KEY(memory_id, backend, start_byte), CHECK(start_byte>=0 AND end_byte>start_byte));
CREATE TABLE IF NOT EXISTS english_summary(
 memory_id INTEGER PRIMARY KEY REFERENCES memory ON DELETE CASCADE,
 digest TEXT NOT NULL, translation TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS local_models(id INTEGER PRIMARY KEY CHECK(id=1), settings TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS project_sync(
 workspace_id INTEGER PRIMARY KEY REFERENCES workspace(id),
 minutes INTEGER NOT NULL CHECK(minutes IN (1,5,15,60)),
 next_at INTEGER NOT NULL,
 checked_at INTEGER, observations INTEGER, withdrawn INTEGER, failures INTEGER);
CREATE TABLE IF NOT EXISTS mcp_activity(
 project TEXT NOT NULL, client TEXT NOT NULL, last_call INTEGER NOT NULL,
 PRIMARY KEY(project,client));
CREATE TABLE IF NOT EXISTS local_weight(
 role TEXT PRIMARY KEY, path TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS auto_brief(
 workspace_id INTEGER PRIMARY KEY REFERENCES project_sync(workspace_id) ON DELETE CASCADE,
 dirty INTEGER NOT NULL DEFAULT 1, completed INTEGER, failure TEXT);
CREATE TABLE IF NOT EXISTS model_autostart(
 role TEXT PRIMARY KEY REFERENCES local_weight(role) ON DELETE CASCADE);
CREATE TABLE IF NOT EXISTS memory_locus(
 memory_id INTEGER NOT NULL REFERENCES memory,
 path TEXT NOT NULL,
 stable_id TEXT NOT NULL DEFAULT '',
 symbol_name TEXT NOT NULL DEFAULT '',
 body_hash TEXT NOT NULL DEFAULT '',
 file_digest TEXT NOT NULL DEFAULT '',
 signature TEXT NOT NULL DEFAULT '',
 PRIMARY KEY(memory_id, path, stable_id, symbol_name));
CREATE INDEX IF NOT EXISTS memory_locus_path ON memory_locus(path);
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
