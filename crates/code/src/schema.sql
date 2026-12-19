PRAGMA foreign_keys=ON;
CREATE TABLE IF NOT EXISTS code_file(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
 UNIQUE(project,path));
CREATE TABLE IF NOT EXISTS code_symbol(
 id INTEGER PRIMARY KEY, file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
 name TEXT NOT NULL, qualified TEXT NOT NULL, kind TEXT NOT NULL,
 first_line INTEGER NOT NULL, last_line INTEGER NOT NULL, snippet TEXT NOT NULL,
 calls TEXT NOT NULL, facts TEXT NOT NULL DEFAULT '[]', flow TEXT NOT NULL DEFAULT '{}', is_test INTEGER NOT NULL DEFAULT 0,
 stable_id TEXT NOT NULL DEFAULT '', signature TEXT NOT NULL DEFAULT '',
 body_hash TEXT NOT NULL DEFAULT '');
CREATE INDEX IF NOT EXISTS code_by_file ON code_symbol(file);
CREATE INDEX IF NOT EXISTS code_by_name ON code_symbol(name);
CREATE INDEX IF NOT EXISTS code_by_folded_name ON code_symbol(name COLLATE NOCASE);
CREATE INDEX IF NOT EXISTS code_by_qualified ON code_symbol(qualified);
CREATE TABLE IF NOT EXISTS code_chunk(
 id INTEGER PRIMARY KEY, symbol INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
 first_line INTEGER NOT NULL, last_line INTEGER NOT NULL, body TEXT NOT NULL, prefix TEXT NOT NULL,
 vector BLOB, model TEXT);
CREATE INDEX IF NOT EXISTS chunks_by_symbol ON code_chunk(symbol,first_line);
-- Empty on a fresh automatic index. Avoid visiting every passage just to
-- discover that the user never requested a manual full embedding.
CREATE INDEX IF NOT EXISTS code_chunk_vectors ON code_chunk(model,symbol) WHERE vector IS NOT NULL;
-- Shared document columns, indexes and last-user deletion triggers are installed
-- together by postings::migrate for new and legacy databases.
CREATE VIRTUAL TABLE IF NOT EXISTS code_passages USING fts5(symbol,path,body, tokenize='porter unicode61');
CREATE VIRTUAL TABLE IF NOT EXISTS code_terms USING fts5(symbol,path,body, tokenize='porter unicode61');
CREATE TABLE IF NOT EXISTS code_call(
 caller INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
 name TEXT NOT NULL, receiver TEXT NOT NULL, line INTEGER NOT NULL,
 col INTEGER NOT NULL DEFAULT 0,
 target INTEGER REFERENCES code_symbol ON DELETE SET NULL,
 inference TEXT, inferred_type TEXT, resolution TEXT, confidence REAL,
 forwarded INTEGER REFERENCES code_file ON DELETE SET NULL,
 declared INTEGER REFERENCES code_file ON DELETE SET NULL,
 PRIMARY KEY(caller,name,receiver,line,col));
CREATE INDEX IF NOT EXISTS code_call_by_name ON code_call(name,caller);
CREATE INDEX IF NOT EXISTS code_linked_callers ON code_call(caller) WHERE target IS NOT NULL;
CREATE INDEX IF NOT EXISTS code_incoming ON code_call(target);
CREATE TABLE IF NOT EXISTS code_import(
 file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
 local TEXT NOT NULL, module TEXT NOT NULL, original TEXT NOT NULL, line INTEGER NOT NULL,
 target INTEGER REFERENCES code_file ON DELETE SET NULL,
 PRIMARY KEY(file,local,module,original,line));
CREATE INDEX IF NOT EXISTS imports_by_target ON code_import(target);
CREATE INDEX IF NOT EXISTS imports_by_name ON code_import(local,file);
CREATE TABLE IF NOT EXISTS code_rel(
 src INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
 kind TEXT NOT NULL,
 name TEXT NOT NULL,
 receiver TEXT NOT NULL DEFAULT '',
 line INTEGER NOT NULL,
 target INTEGER REFERENCES code_symbol ON DELETE SET NULL,
 resolution TEXT,
 confidence REAL,
 PRIMARY KEY(src,kind,name,receiver,line));
CREATE INDEX IF NOT EXISTS code_rel_by_kind ON code_rel(kind,target);
CREATE INDEX IF NOT EXISTS code_rel_incoming ON code_rel(target);
CREATE TABLE IF NOT EXISTS code_impl(
 file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
 trait_name TEXT NOT NULL, type_name TEXT NOT NULL, line INTEGER NOT NULL,
 PRIMARY KEY(file,trait_name,type_name,line));
CREATE INDEX IF NOT EXISTS code_impl_by_trait ON code_impl(trait_name);

-- Extractive symbol summaries use the same row ids as whole definitions.
CREATE VIRTUAL TABLE IF NOT EXISTS code_purpose USING fts5(
    name, actions, topics, tokenize='porter unicode61');
CREATE TRIGGER IF NOT EXISTS remove_purpose AFTER DELETE ON code_symbol BEGIN
 DELETE FROM code_purpose WHERE rowid=old.id;
END;
CREATE TABLE IF NOT EXISTS code_module(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL,
 summary TEXT NOT NULL, vector BLOB, model TEXT, UNIQUE(project,path));

-- Automatic indexing is separate from manually supplied full vectors. Each
-- project owns its bindings. Only exact inputs share a physical vector.
CREATE TABLE IF NOT EXISTS code_scope(
 id INTEGER PRIMARY KEY, project TEXT NOT NULL UNIQUE,
 repository BLOB NOT NULL, namespace BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS code_vector(
 id INTEGER PRIMARY KEY, key BLOB NOT NULL UNIQUE, vector BLOB);
CREATE TABLE IF NOT EXISTS code_ref(
 -- Never recycle an identity that a worker might still be encoding.
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 scope INTEGER NOT NULL REFERENCES code_scope ON DELETE CASCADE,
 input INTEGER REFERENCES code_vector,
 symbol INTEGER REFERENCES code_symbol ON DELETE CASCADE,
 module INTEGER REFERENCES code_module ON DELETE CASCADE,
 chunk INTEGER REFERENCES code_chunk ON DELETE CASCADE,
 wanted INTEGER NOT NULL DEFAULT 0,
 CHECK((symbol IS NOT NULL)+(module IS NOT NULL)+(chunk IS NOT NULL)=1));
CREATE UNIQUE INDEX IF NOT EXISTS brief_ref ON code_ref(symbol) WHERE symbol IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS module_ref ON code_ref(module) WHERE module IS NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS body_ref ON code_ref(chunk) WHERE chunk IS NOT NULL;
CREATE INDEX IF NOT EXISTS code_ref_scope ON code_ref(scope,input,symbol,chunk);
CREATE INDEX IF NOT EXISTS code_ref_input ON code_ref(input);
CREATE INDEX IF NOT EXISTS code_requests ON code_ref(scope) WHERE wanted=1;

-- Changes for long-lived readers. There is at most one cursor per live
-- vector. Rebinding replaces the project token, while filling empty slots
-- only advances the cursor. A wanted flag alone changes neither.
CREATE TABLE IF NOT EXISTS code_revision(
 scope INTEGER PRIMARY KEY REFERENCES code_scope ON DELETE CASCADE,
 token BLOB NOT NULL DEFAULT (randomblob(16)));
CREATE TABLE IF NOT EXISTS code_filled(
 seq INTEGER PRIMARY KEY AUTOINCREMENT,
 input INTEGER NOT NULL UNIQUE REFERENCES code_vector ON DELETE CASCADE);
CREATE TRIGGER IF NOT EXISTS reset_on_unbind AFTER DELETE ON code_ref BEGIN
 DELETE FROM code_revision WHERE scope=old.scope;
END;
CREATE TRIGGER IF NOT EXISTS reset_on_bind AFTER INSERT ON code_ref BEGIN
 DELETE FROM code_revision WHERE scope=new.scope;
END;
CREATE TRIGGER IF NOT EXISTS record_vector_fill AFTER UPDATE OF vector ON code_vector
 WHEN new.vector IS NOT NULL BEGIN
 INSERT OR REPLACE INTO code_filled(input) VALUES(new.id);
END;
CREATE TRIGGER IF NOT EXISTS reset_on_rewrite AFTER UPDATE OF vector ON code_vector
 WHEN old.vector IS NOT NULL BEGIN
 UPDATE code_revision SET token=randomblob(16)
 WHERE scope IN (SELECT scope FROM code_ref WHERE input=new.id);
END;
CREATE TRIGGER IF NOT EXISTS invalidate_module_ref AFTER UPDATE OF summary ON code_module
 WHEN old.summary IS NOT new.summary BEGIN
 DELETE FROM code_ref WHERE module=old.id;
END;

-- Defer GC until a changed file has reacquired its unchanged inputs. Only
-- inspect released keys, never the entire vector store on every save.
CREATE TABLE IF NOT EXISTS code_released(input INTEGER PRIMARY KEY);
CREATE TRIGGER IF NOT EXISTS release_code_input AFTER DELETE ON code_ref
 WHEN old.input IS NOT NULL BEGIN
 INSERT OR IGNORE INTO code_released VALUES(old.input);
END;

-- One path-free extraction per repository, grammar, extractor and Git blob.
-- The working-copy digest is also checked independently of the Git OID.
CREATE TABLE IF NOT EXISTS code_blob(
 id INTEGER PRIMARY KEY, repository BLOB NOT NULL, version BLOB NOT NULL,
 oid BLOB NOT NULL, grammar TEXT NOT NULL, digest TEXT NOT NULL, payload BLOB NOT NULL,
 UNIQUE(repository,version,oid,grammar,digest));
CREATE TABLE IF NOT EXISTS code_blob_ref(
 file INTEGER PRIMARY KEY REFERENCES code_file ON DELETE CASCADE,
 blob INTEGER NOT NULL REFERENCES code_blob);
CREATE INDEX IF NOT EXISTS code_blob_users ON code_blob_ref(blob);

-- Content-addressed revision parse products. Independent of working-tree paths
-- so `commit` / `diff` reuse parsed blobs across CLI invocations.
CREATE TABLE IF NOT EXISTS code_rev_parse(
 parser_version BLOB NOT NULL,
 lang TEXT NOT NULL,
 blob_sha256 TEXT NOT NULL,
 payload BLOB NOT NULL,
 used_at INTEGER NOT NULL,
 PRIMARY KEY(parser_version, lang, blob_sha256));
CREATE INDEX IF NOT EXISTS code_rev_parse_used ON code_rev_parse(used_at);

-- Committed-tree graph and snapshot derivatives. The cache key includes the
-- repository identity, commit, tree, file policy, parser, profile and local
-- history inputs, so entries can be reused safely across linked worktrees.
CREATE TABLE IF NOT EXISTS code_revision_cache(
 cache_key BLOB PRIMARY KEY,
 family TEXT NOT NULL,
 cache_version TEXT NOT NULL,
 repository BLOB NOT NULL,
 revision TEXT NOT NULL,
 tree TEXT NOT NULL,
 profile TEXT NOT NULL,
 files_digest TEXT NOT NULL,
 policy_digest TEXT NOT NULL,
 history_digest TEXT NOT NULL,
 payload BLOB NOT NULL,
 created_at INTEGER NOT NULL,
 accessed_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS code_revision_cache_accessed
 ON code_revision_cache(accessed_at);

-- Positional three-character postings. Contentless storage avoids duplicating
-- text and allows an exact substring check against the original row.
CREATE VIRTUAL TABLE IF NOT EXISTS code_names3 USING fts5(
 qualified,content='',contentless_delete=1,tokenize='trigram',detail=full);
-- Legacy blobs remain readable until each project refreshes.
CREATE TABLE IF NOT EXISTS code_trigram(
 id INTEGER PRIMARY KEY, key BLOB UNIQUE NOT NULL, postings BLOB NOT NULL);
CREATE TABLE IF NOT EXISTS code_trigram_ref(
 blob INTEGER NOT NULL REFERENCES code_blob ON DELETE CASCADE,
 base INTEGER NOT NULL, segment INTEGER NOT NULL REFERENCES code_trigram,
 PRIMARY KEY(blob,base)) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS code_trigram_users ON code_trigram_ref(segment);
CREATE TABLE IF NOT EXISTS code_positions(
 blob INTEGER PRIMARY KEY REFERENCES code_blob ON DELETE CASCADE, postings BLOB NOT NULL);

CREATE TABLE IF NOT EXISTS code_endpoint(
 wrapper INTEGER PRIMARY KEY REFERENCES code_symbol ON DELETE CASCADE,
 route TEXT NOT NULL, tag TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS code_request(
 caller INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
 name TEXT NOT NULL, line INTEGER NOT NULL, op_hash BLOB NOT NULL,
 PRIMARY KEY(caller,name,line,op_hash));
CREATE TABLE IF NOT EXISTS code_arm(
 dispatcher INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
 route TEXT NOT NULL, tag TEXT NOT NULL, operation TEXT NOT NULL, op_hash BLOB NOT NULL, branch INTEGER NOT NULL,
 site INTEGER NOT NULL, name TEXT NOT NULL, receiver TEXT NOT NULL,
 PRIMARY KEY(dispatcher,branch,site,name,receiver));
CREATE INDEX IF NOT EXISTS code_arm_by_route ON code_arm(route,tag,op_hash);

-- Non-code text is never scheduled for symbol or passage embedding.
CREATE VIRTUAL TABLE IF NOT EXISTS code_text USING fts5(path,body);
CREATE TABLE IF NOT EXISTS code_go_module(
 file INTEGER PRIMARY KEY REFERENCES code_file ON DELETE CASCADE, module TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS remove_code_text AFTER DELETE ON code_file
 WHEN old.path GLOB '*.md' OR old.path GLOB '*.markdown' OR old.path GLOB '*.mdx' OR old.path GLOB '*.sql'
 BEGIN DELETE FROM code_text WHERE rowid=old.id; END;
