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
