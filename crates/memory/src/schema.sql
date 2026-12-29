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

-- Skill receipts refer to reviewed local evidence, never session bodies.
CREATE TABLE IF NOT EXISTS skill_installation(
 memory_id INTEGER PRIMARY KEY REFERENCES memory,
 digest TEXT NOT NULL, file_hash TEXT NOT NULL, path TEXT NOT NULL,
 commands TEXT NOT NULL, validation_watermark INTEGER NOT NULL, installed_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS skill_usage(
 memory_id INTEGER NOT NULL REFERENCES skill_installation, checkpoint_id TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('passed','failed')), recorded_at INTEGER NOT NULL,
 PRIMARY KEY(memory_id,checkpoint_id));

-- Authoring a shared rule does not publish a project memory. Only the
-- independently reviewed text and condition can cross the target boundary.
CREATE TABLE IF NOT EXISTS shared_revision(
 id INTEGER PRIMARY KEY, owner TEXT NOT NULL, topic TEXT NOT NULL,
 body TEXT NOT NULL, condition TEXT NOT NULL, group_name TEXT,
 previous INTEGER REFERENCES shared_revision,
 state TEXT NOT NULL CHECK(state IN ('pending','active','rejected','revoked','superseded')),
 created_at INTEGER NOT NULL, reviewed_at INTEGER);
CREATE INDEX IF NOT EXISTS shared_owner ON shared_revision(owner,id);
CREATE TABLE IF NOT EXISTS shared_rule_support(
 revision INTEGER NOT NULL REFERENCES shared_revision,
 memory_id INTEGER NOT NULL REFERENCES memory, approval INTEGER NOT NULL,
 fingerprint TEXT NOT NULL, PRIMARY KEY(revision,memory_id));
CREATE TABLE IF NOT EXISTS shared_member(
 id INTEGER PRIMARY KEY, owner TEXT NOT NULL, group_name TEXT NOT NULL, target TEXT NOT NULL,
 joined_at INTEGER NOT NULL, left_at INTEGER);
CREATE UNIQUE INDEX IF NOT EXISTS current_rule_member ON shared_member(owner,group_name,target) WHERE left_at IS NULL;
CREATE TABLE IF NOT EXISTS shared_rule_grant(
 id INTEGER PRIMARY KEY, revision INTEGER NOT NULL REFERENCES shared_revision,
 member INTEGER REFERENCES shared_member, target TEXT NOT NULL, channel TEXT NOT NULL,
 reference TEXT NOT NULL UNIQUE, granted_at INTEGER NOT NULL, withdrawn_at INTEGER);
CREATE UNIQUE INDEX IF NOT EXISTS current_rule_grant ON shared_rule_grant(target,channel,revision) WHERE withdrawn_at IS NULL;
CREATE TABLE IF NOT EXISTS shared_rule_delivery(
 grant_id INTEGER NOT NULL REFERENCES shared_rule_grant, delivered_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS shared_rule_receipts ON shared_rule_delivery(grant_id);

-- Random stream identities survive retries and are independent of local IDs.
CREATE TABLE IF NOT EXISTS team_stream(
 root INTEGER PRIMARY KEY REFERENCES shared_revision, uid TEXT NOT NULL UNIQUE);
CREATE TABLE IF NOT EXISTS team_sent(
 endpoint TEXT NOT NULL, uid TEXT NOT NULL REFERENCES team_stream(uid),
 revision INTEGER NOT NULL REFERENCES shared_revision, version INTEGER NOT NULL,
 tip TEXT NOT NULL, PRIMARY KEY(endpoint,uid));
CREATE TABLE IF NOT EXISTS team_inbox(
 project TEXT NOT NULL, endpoint TEXT NOT NULL, uid TEXT NOT NULL,
 version INTEGER NOT NULL, tip TEXT NOT NULL, group_name TEXT NOT NULL,
 revision INTEGER REFERENCES shared_revision,
 PRIMARY KEY(project,endpoint,uid));
CREATE TABLE IF NOT EXISTS team_import(
 revision INTEGER PRIMARY KEY REFERENCES shared_revision, uid TEXT NOT NULL, tip TEXT NOT NULL);

CREATE TABLE IF NOT EXISTS curation_policy(
 project TEXT PRIMARY KEY, capacity INTEGER NOT NULL, per_topic INTEGER NOT NULL, refreshed_at INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS curation_selection(
 project TEXT NOT NULL,memory_id INTEGER NOT NULL REFERENCES memory,
 PRIMARY KEY(project,memory_id));
-- A process may exit after Git accepts a push but before recording its receipt.
CREATE TABLE IF NOT EXISTS team_attempt(
 endpoint TEXT NOT NULL, uid TEXT NOT NULL REFERENCES team_stream(uid),
 revision INTEGER NOT NULL REFERENCES shared_revision, version INTEGER NOT NULL,
 tip TEXT NOT NULL, PRIMARY KEY(endpoint,uid,tip));

-- No external delivery or backlog until a project explicitly opts in.
CREATE TABLE IF NOT EXISTS webhook_target(
 project TEXT PRIMARY KEY, url TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS webhook_outbox(
 id INTEGER PRIMARY KEY, event_id TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
 project TEXT NOT NULL REFERENCES webhook_target(project) ON DELETE CASCADE,
 memory_id INTEGER NOT NULL, event TEXT NOT NULL, created INTEGER NOT NULL DEFAULT (unixepoch()),
 attempts INTEGER NOT NULL DEFAULT 0, lease_until INTEGER NOT NULL DEFAULT 0);
CREATE INDEX IF NOT EXISTS webhook_queue ON webhook_outbox(project,id);
CREATE TRIGGER IF NOT EXISTS webhook_review AFTER UPDATE OF state ON memory
WHEN (new.state='active') != (old.state='active')
AND EXISTS(SELECT 1 FROM webhook_target WHERE project=new.project)
BEGIN
 INSERT INTO webhook_outbox(project,memory_id,event) VALUES(new.project,new.id,
 CASE WHEN new.state='active' THEN 'recorded' ELSE 'retracted' END);
END;
CREATE TRIGGER IF NOT EXISTS webhook_health AFTER UPDATE OF health,drift,conflict ON memory_lifecycle
WHEN old.health!=new.health OR old.drift!=new.drift OR old.conflict!=new.conflict
BEGIN
 INSERT INTO webhook_outbox(project,memory_id,event)
 SELECT m.project,m.id,'refreshed' FROM memory m JOIN webhook_target t ON m.project=t.project
 WHERE m.id=new.memory_id AND m.state='active';
END;

-- The review target belongs to this project. Only explicit local confirmation
-- may turn a suggestion into an edit. A different evidence digest is new work.
CREATE TABLE IF NOT EXISTS comparison_suggestion(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL,
 pair INTEGER NOT NULL REFERENCES memory_comparison,
 target INTEGER NOT NULL REFERENCES memory, digest TEXT NOT NULL,
 advice TEXT NOT NULL, state TEXT NOT NULL DEFAULT 'pending',
 created_at INTEGER NOT NULL, decided_at INTEGER, result INTEGER,
 UNIQUE(project,pair,target,digest));

-- A dependency is an ordinary locus with removable, reviewer-owned provenance.
-- Existing manual rows are never adopted by this table.
CREATE TABLE IF NOT EXISTS memory_dependency(
 memory_id INTEGER NOT NULL, path TEXT NOT NULL, stable_id TEXT NOT NULL,
 symbol_name TEXT NOT NULL, origin TEXT NOT NULL, relation TEXT NOT NULL,
 actor TEXT NOT NULL, revision TEXT NOT NULL, confirmed_at INTEGER NOT NULL,
 PRIMARY KEY(memory_id,stable_id),
 FOREIGN KEY(memory_id,path,stable_id,symbol_name)
 REFERENCES memory_locus(memory_id,path,stable_id,symbol_name) ON DELETE CASCADE);
-- An explicit manual rebind takes ownership even when the bytes are unchanged.
CREATE TRIGGER IF NOT EXISTS dependency_manual_override AFTER UPDATE ON memory_locus
BEGIN
 DELETE FROM memory_dependency WHERE memory_id=old.memory_id AND path=old.path
 AND stable_id=old.stable_id AND symbol_name=old.symbol_name;
END;
