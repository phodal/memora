CREATE TABLE IF NOT EXISTS source_binding(
 project TEXT NOT NULL, agent TEXT NOT NULL, path TEXT NOT NULL, generation INTEGER NOT NULL,
 PRIMARY KEY(project,agent,path));
CREATE TABLE IF NOT EXISTS source_cursor(
 project TEXT NOT NULL, agent TEXT NOT NULL, path TEXT NOT NULL,
 digest TEXT NOT NULL, offset INTEGER NOT NULL, workspace TEXT,
 PRIMARY KEY(project,agent,path));
-- Library ids stay unambiguous across source material and explicit proposals.
CREATE TABLE IF NOT EXISTS library_identity(id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS source_document(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL, kind TEXT NOT NULL, content TEXT NOT NULL,
 digest TEXT NOT NULL, observed_at INTEGER NOT NULL,
 UNIQUE(project,kind,digest), UNIQUE(project,id));
CREATE TABLE IF NOT EXISTS source_record(
 occurrence INTEGER PRIMARY KEY, project TEXT NOT NULL, document_id INTEGER NOT NULL,
 agent TEXT NOT NULL, path TEXT NOT NULL, position TEXT NOT NULL, role TEXT NOT NULL,
 event_time TEXT, revision TEXT NOT NULL, live INTEGER NOT NULL,
 FOREIGN KEY(project,document_id) REFERENCES source_document(project,id),
 UNIQUE(project,agent,path,position,revision));
CREATE INDEX IF NOT EXISTS source_by_document ON source_record(document_id,live);
CREATE INDEX IF NOT EXISTS source_stream ON source_record(project,agent,path,live);
CREATE VIRTUAL TABLE IF NOT EXISTS source_terms USING fts5(body);

-- The host can extend this read projection with unclassified legacy imports.
CREATE VIEW IF NOT EXISTS source_messages AS
 SELECT r.occurrence,r.document_id AS id,r.project,r.agent,r.path,r.position,r.role,r.event_time,
        d.content,d.kind,d.observed_at
 FROM source_record r JOIN source_document d ON d.id=r.document_id
 WHERE r.live AND r.role IN ('user','assistant');

-- Only complete plain transcripts with a stable Unix change stamp qualify.
CREATE TABLE IF NOT EXISTS source_file_stamp(
 project TEXT NOT NULL, agent TEXT NOT NULL, path TEXT NOT NULL,
 generation INTEGER NOT NULL, stamp TEXT NOT NULL,
 PRIMARY KEY(project,agent,path),
 FOREIGN KEY(project,agent,path) REFERENCES source_cursor ON DELETE CASCADE);
