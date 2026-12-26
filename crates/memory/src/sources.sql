-- The original (positive) library ids remain usable in local links. An imported
-- document has no memory or audit row until a user explicitly proposes it.
CREATE TABLE IF NOT EXISTS legacy_observation_map(
 memory_id INTEGER NOT NULL, agent TEXT NOT NULL, path TEXT NOT NULL, position TEXT NOT NULL,
 occurrence INTEGER NOT NULL REFERENCES source_record, PRIMARY KEY(memory_id,agent,path,position));
CREATE TABLE IF NOT EXISTS source_migration(
 version INTEGER PRIMARY KEY, migrated INTEGER NOT NULL, retained INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS memory_support(
 summary INTEGER NOT NULL REFERENCES memory, observation INTEGER NOT NULL REFERENCES source_document,
 PRIMARY KEY(summary,observation));
CREATE INDEX IF NOT EXISTS source_support_by_document ON memory_support(observation);
CREATE TABLE IF NOT EXISTS memory_source_ref(
 memory_id INTEGER NOT NULL REFERENCES memory, document_id INTEGER NOT NULL REFERENCES source_document,
 occurrence INTEGER NOT NULL REFERENCES source_record, PRIMARY KEY(memory_id,document_id,occurrence));
CREATE TABLE IF NOT EXISTS source_embedding(
 document_id INTEGER NOT NULL REFERENCES source_document, model TEXT NOT NULL, backend TEXT NOT NULL,
 digest TEXT NOT NULL, start_byte INTEGER NOT NULL, end_byte INTEGER NOT NULL, vector BLOB NOT NULL,
 PRIMARY KEY(document_id,backend,start_byte));
CREATE VIEW IF NOT EXISTS library_support AS
 SELECT summary,observation FROM support
 UNION ALL SELECT summary,observation FROM memory_support;
CREATE VIEW IF NOT EXISTS library_memory AS
 SELECT * FROM memory
 UNION ALL
 SELECT d.id,d.project,d.digest,d.kind,d.content,NULL,'source',d.observed_at,NULL,NULL,NULL
 FROM source_document d WHERE NOT EXISTS(SELECT 1 FROM memory m WHERE m.id=d.id);
CREATE VIEW IF NOT EXISTS library_evidence AS
 SELECT -e.rowid AS rowid,e.* FROM evidence e
 WHERE NOT EXISTS(SELECT 1 FROM source_document d WHERE d.id=e.memory_id)
 UNION ALL
 SELECT r.occurrence,r.document_id,r.agent,r.path,r.position,r.role,r.event_time,d.digest,r.live
 FROM source_record r JOIN source_document d ON d.id=r.document_id;

-- Keep old, unclassified occurrences readable without treating them as new imports.
DROP VIEW IF EXISTS source_messages;
CREATE VIEW source_messages AS
 SELECT r.occurrence,d.id,d.project,r.agent,r.path,r.position,r.role,r.event_time,
        d.content,d.kind,d.observed_at
 FROM source_record r JOIN source_document d ON d.id=r.document_id
 WHERE r.live AND r.role IN ('user','assistant')
 UNION ALL
 SELECT -e.rowid,m.id,m.project,e.agent,e.path,e.position,e.role,e.event_time,
        m.content,m.kind,m.observed_at
 FROM evidence e JOIN memory m ON m.id=e.memory_id
 WHERE e.live AND e.role IN ('user','assistant')
 AND NOT EXISTS(SELECT 1 FROM source_document WHERE id=m.id);

-- The local source browser sees every occurrence. Review, scoring and
-- verification see only the occurrences that supported the proposal.
CREATE VIEW IF NOT EXISTS direct_support_evidence AS
 SELECT e.memory_id AS owner,e.* FROM library_evidence e
 WHERE NOT EXISTS(SELECT 1 FROM memory_source_ref p WHERE p.memory_id=e.memory_id AND p.document_id=e.memory_id)
 UNION ALL
 SELECT p.memory_id,r.occurrence,r.document_id,r.agent,r.path,r.position,r.role,r.event_time,d.digest,r.live
 FROM memory_source_ref p JOIN source_record r USING(document_id,occurrence)
 JOIN source_document d ON d.id=p.document_id;

CREATE VIEW IF NOT EXISTS support_evidence AS
 SELECT * FROM direct_support_evidence
 UNION ALL
 SELECT s.summary,e.rowid,e.memory_id,e.agent,e.path,e.position,e.role,e.event_time,e.hash,e.live
 FROM support s JOIN direct_support_evidence e ON e.owner=s.observation;

-- Preserve existing approval, audit, graph and verification readers on
-- promoted documents. Raw imports never write a memory.
CREATE TRIGGER IF NOT EXISTS sync_promoted_insert AFTER INSERT ON source_record
 WHEN EXISTS(SELECT 1 FROM memory WHERE id=new.document_id AND project=new.project)
 BEGIN
 INSERT INTO evidence SELECT new.document_id,new.agent,new.path,new.position,new.role,new.event_time,digest,new.live
 FROM source_document WHERE id=new.document_id
 ON CONFLICT(memory_id,agent,path,position) DO UPDATE SET live=excluded.live,role=excluded.role,event_time=excluded.event_time;
 END;
CREATE TRIGGER IF NOT EXISTS sync_promoted_update AFTER UPDATE OF live ON source_record
 WHEN EXISTS(SELECT 1 FROM memory WHERE id=new.document_id AND project=new.project)
 BEGIN
 UPDATE evidence SET live=new.live,role=new.role,event_time=new.event_time
 WHERE memory_id=new.document_id AND agent=new.agent AND path=new.path AND position=new.position;
 END;
CREATE TRIGGER IF NOT EXISTS sync_cursor_insert AFTER INSERT ON source_cursor BEGIN
 INSERT OR REPLACE INTO checkpoint VALUES(new.project,new.agent,new.path,new.digest,new.offset,new.workspace);
 END;
CREATE TRIGGER IF NOT EXISTS sync_cursor_delete AFTER DELETE ON source_cursor BEGIN
 DELETE FROM checkpoint WHERE project=old.project AND agent=old.agent AND path=old.path;
 END;
CREATE TRIGGER IF NOT EXISTS reserve_library_id AFTER INSERT ON memory BEGIN
 SELECT RAISE(ABORT,'reserved source id') WHERE EXISTS(
   SELECT 1 FROM source_document d WHERE d.id=new.id AND
    (new.project!=d.project OR new.fingerprint!='source:'||d.kind||':'||d.digest));
 INSERT OR IGNORE INTO library_identity VALUES(new.id);
 END;

-- A support group is grounded by any live copy of its source document.
-- Each independently selected group must remain grounded.
DROP VIEW IF EXISTS supported_memory;
CREATE VIEW IF NOT EXISTS grounded_memory AS
 SELECT m.*,
 (CASE WHEN EXISTS(SELECT 1 FROM memory_source_ref p WHERE p.memory_id=m.id AND p.document_id=m.id)
  THEN (SELECT count(*) FROM memory_source_ref p JOIN source_record r USING(occurrence,document_id)
       WHERE p.memory_id=m.id AND p.document_id=m.id AND r.project=m.project AND r.live)
  ELSE (SELECT count(*) FROM evidence e WHERE e.memory_id=m.id AND e.live) END)
 + (SELECT count(*) FROM library_support s WHERE s.summary=m.id) AS sources,
 (EXISTS (SELECT 1 FROM memory_support s LEFT JOIN memory orig ON orig.id=s.observation
       WHERE s.summary=m.id AND (orig.state NOT IN ('active','pending','source')
        OR NOT EXISTS(SELECT 1 FROM memory_source_ref pin JOIN source_record r USING(occurrence,document_id)
            WHERE pin.memory_id=m.id AND r.project=m.project AND r.document_id=s.observation AND r.live)))
  OR (NOT EXISTS(SELECT 1 FROM evidence d WHERE d.memory_id=m.id AND d.agent='distill' AND d.role='pattern' AND d.live)
      AND EXISTS(SELECT 1 FROM support s LEFT JOIN memory orig ON orig.id=s.observation
         WHERE s.summary=m.id AND (orig.id IS NULL OR orig.project!=m.project OR orig.state NOT IN ('active','pending','source')
           OR NOT EXISTS(SELECT 1 FROM evidence e WHERE e.memory_id=orig.id AND e.live))))) AS missing_group,
 EXISTS(SELECT 1 FROM evidence d WHERE d.memory_id=m.id AND d.agent='distill' AND d.role='pattern' AND d.live) AS pattern
 FROM memory m;

-- Patterns may depend on ordinary approved summaries, never on other patterns.
CREATE VIEW IF NOT EXISTS supported_memory_v2 AS
 SELECT m.id,m.project,m.fingerprint,m.kind,m.content,m.topic,m.state,m.observed_at,m.valid_from,
 CASE WHEN m.pattern THEN (SELECT min(deadline) FROM (
      SELECT m.valid_until AS deadline UNION ALL
      SELECT orig.valid_until FROM support s JOIN memory orig ON orig.id=s.observation WHERE s.summary=m.id))
      ELSE m.valid_until END AS valid_until,
 m.replaces,m.sources,
 (m.missing_group OR (m.pattern AND EXISTS (
    SELECT 1 FROM support s LEFT JOIN grounded_memory orig ON orig.id=s.observation
    WHERE s.summary=m.id AND (orig.id IS NULL OR orig.project!=m.project OR orig.pattern
       OR orig.state!='active' OR orig.sources=0 OR orig.missing_group)))) AS missing_support
 FROM grounded_memory m;
CREATE VIEW supported_memory AS SELECT * FROM supported_memory_v2;
CREATE VIEW IF NOT EXISTS supported_library AS
 SELECT * FROM supported_memory_v2
 UNION ALL
 SELECT d.id,d.project,d.digest,d.kind,d.content,NULL,'source',d.observed_at,NULL,NULL,NULL,
   (SELECT count(*) FROM source_record r WHERE r.document_id=d.id AND r.live),0
 FROM source_document d WHERE NOT EXISTS (SELECT 1 FROM memory m WHERE m.id=d.id);
