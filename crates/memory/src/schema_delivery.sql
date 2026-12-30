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
