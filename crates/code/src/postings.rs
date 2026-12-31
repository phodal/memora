//! Share the immutable FTS documents, never another checkout's graph or
//! visibility. A new projection gets a larger SQLite rowid than its donor.
//! Thus a document id cannot be recycled while any projection still uses it.
use super::{CodeIndex, tree::ParsedFile};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn migrate(db: &Connection) -> Result<()> {
    if !db
        .prepare("SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='fts'")?
        .exists([])?
    {
        db.execute_batch("
            ALTER TABLE code_symbol ADD COLUMN fts INTEGER;
            ALTER TABLE code_chunk ADD COLUMN fts INTEGER;
            CREATE INDEX code_definition_users ON code_symbol(coalesce(fts,id));
            CREATE INDEX code_passage_users ON code_chunk(coalesce(fts,id));
            DROP TRIGGER IF EXISTS code_terms_remove;
            DROP TRIGGER IF EXISTS drop_code_name;
            DROP TRIGGER IF EXISTS remove_passage;
            CREATE TRIGGER code_terms_remove AFTER DELETE ON code_symbol
            WHEN NOT EXISTS(SELECT 1 FROM code_symbol WHERE coalesce(fts,id)=coalesce(old.fts,old.id))
            BEGIN
                DELETE FROM code_terms WHERE rowid=coalesce(old.fts,old.id);
                DELETE FROM code_names3 WHERE rowid=coalesce(old.fts,old.id);
            END;
            CREATE TRIGGER remove_passage AFTER DELETE ON code_chunk
            WHEN NOT EXISTS(SELECT 1 FROM code_chunk WHERE coalesce(fts,id)=coalesce(old.fts,old.id))
            BEGIN
                DELETE FROM code_passages WHERE rowid=coalesce(old.fts,old.id);
            END;
        ")?;
    }
    // Project-scoped lookups keep a shared document from fanning out to every
    // worktree before the current checkout is applied. Search stays readable
    // on a legacy database until this refresh backfills the new columns.
    if db
        .prepare("SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='fts'")?
        .exists([])?
    {
        if !db
            .prepare("SELECT 1 FROM pragma_table_info('code_symbol') WHERE name='project'")?
            .exists([])?
        {
            db.execute_batch(
                "
                ALTER TABLE code_symbol ADD COLUMN project TEXT;
                ALTER TABLE code_chunk ADD COLUMN project TEXT;
            ",
            )?;
        }
        db.execute_batch(
            "
            UPDATE code_symbol SET project=(
                SELECT project FROM code_file WHERE id=code_symbol.file)
            WHERE project IS NULL;
            UPDATE code_chunk SET project=(
                SELECT f.project FROM code_symbol s JOIN code_file f ON f.id=s.file
                WHERE s.id=code_chunk.symbol)
            WHERE project IS NULL;
            CREATE INDEX IF NOT EXISTS code_definition_scope
                ON code_symbol(project, coalesce(fts,id));
            CREATE INDEX IF NOT EXISTS code_passage_scope
                ON code_chunk(project, coalesce(fts,id));
            DROP INDEX IF EXISTS code_symbol_project;
            DROP INDEX IF EXISTS code_chunk_project;
            CREATE INDEX IF NOT EXISTS code_symbol_foreign
                ON code_symbol(project) WHERE fts IS NOT NULL;
            CREATE INDEX IF NOT EXISTS code_chunk_foreign
                ON code_chunk(project) WHERE fts IS NOT NULL;
        ",
        )?;
    }
    // The parser fingerprint invalidates earlier blobs on the first refresh.
    // Keep a shared document alive until its last checkout drops the symbol.
    db.execute_batch(
        "
        CREATE VIRTUAL TABLE IF NOT EXISTS code_functions USING fts5(
            signature,implementation,calls,documentation,
            content='',contentless_delete=1,tokenize='porter unicode61');
        CREATE TRIGGER IF NOT EXISTS remove_function_fields AFTER DELETE ON code_symbol
        WHEN old.kind='function' AND NOT EXISTS(
            SELECT 1 FROM code_symbol WHERE coalesce(fts,id)=coalesce(old.fts,old.id))
        BEGIN
            DELETE FROM code_functions WHERE rowid=coalesce(old.fts,old.id);
        END;
    ",
    )?;
    Ok(())
}

pub(super) const DEFINITION_LIMIT: usize = 150;
const PASSAGE_LIMIT: usize = 600;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lookup {
    /// A single project with direct rowids. Verify every slot after LIMIT.
    Single,
    /// Current project owns every definition and passage document.
    Local,
    /// Shared documents, filtered by the denormalized project column.
    Scoped,
    /// Legacy mapping used until the next refresh installs project columns.
    Mapped,
}

impl Lookup {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Local => "local",
            Self::Scoped => "scoped",
            Self::Mapped => "mapped",
        }
    }
}

#[derive(Default)]
pub(super) struct Documents {
    pub symbols: std::vec::IntoIter<i64>,
    pub chunks: std::vec::IntoIter<i64>,
}

impl CodeIndex<'_> {
    fn has_column(&self, table: &str, column: &str) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached("SELECT 1 FROM pragma_table_info(?1) WHERE name=?2")?
            .exists(params![table, column])?)
    }

    fn owns_documents(&self) -> Result<bool> {
        if self.has_column("code_symbol", "project")? {
            let foreign_symbols = self
                .db
                .prepare_cached(
                    "SELECT 1 FROM code_symbol WHERE project=? AND fts IS NOT NULL LIMIT 1",
                )?
                .exists([self.project])?;
            let foreign_chunks = self
                .db
                .prepare_cached(
                    "SELECT 1 FROM code_chunk WHERE project=? AND fts IS NOT NULL LIMIT 1",
                )?
                .exists([self.project])?;
            return Ok(!foreign_symbols && !foreign_chunks);
        }
        if !self.has_column("code_symbol", "fts")? {
            return Ok(true);
        }
        let foreign_symbols = self
            .db
            .prepare_cached(
                "SELECT 1 FROM code_symbol s JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND s.fts IS NOT NULL LIMIT 1",
            )?
            .exists([self.project])?;
        let foreign_chunks = self
            .db
            .prepare_cached(
                "SELECT 1 FROM code_chunk c JOIN code_symbol s ON s.id=c.symbol
                 JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND c.fts IS NOT NULL LIMIT 1",
            )?
            .exists([self.project])?;
        Ok(!foreign_symbols && !foreign_chunks)
    }

    // Direct rowid lookup is used only after proving every current-project
    // symbol and chunk still owns its document. Deleting the donor tree leaves
    // the remaining checkout holding foreign fts pointers, so that case stays
    // on the mapped or scoped path.
    pub(super) fn document_lookup(&self) -> Result<Lookup> {
        if self.owns_documents()? {
            // Two endpoint seeks on UNIQUE(project,path). Do not push LIMIT
            // through a project filter in a shared database.
            let single = self
                .db
                .prepare_cached(
                    "SELECT (SELECT min(project) FROM code_file) IS ?1
                    AND (SELECT max(project) FROM code_file) IS ?1",
                )?
                .query_row([self.project], |r| r.get::<_, bool>(0))?;
            Ok(if single {
                Lookup::Single
            } else {
                Lookup::Local
            })
        } else if self.has_column("code_symbol", "project")?
            && self.has_column("code_chunk", "project")?
        {
            Ok(Lookup::Scoped)
        } else {
            Ok(Lookup::Mapped)
        }
    }

    // Score in the FTS cursor before fetching business rows. LEFT JOIN
    // preserves holes (orphans or a changed project set) so the caller can
    // retry with filtering before LIMIT. Break ties by direct document id.
    pub(super) fn definition_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Single => {
                "WITH top AS MATERIALIZED (
                    SELECT rowid AS id,bm25(code_terms,8,3,1) AS score
                    FROM code_terms WHERE code_terms MATCH ?2 ORDER BY score,id LIMIT ?3
                 )
                 SELECT CASE WHEN f.id IS NOT NULL THEN s.id END FROM top t
                 LEFT JOIN code_symbol s ON s.id=t.id
                 LEFT JOIN code_file f ON f.id=s.file AND f.project=?1 ORDER BY t.score,t.id"
            }
            Lookup::Local => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s ON s.id=+code_terms.rowid
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT ?3"
            }
            Lookup::Scoped => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s
                 ON s.project=? AND coalesce(s.fts,s.id)=+code_terms.rowid
                 WHERE code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT ?3"
            }
            Lookup::Mapped => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s ON coalesce(s.fts,s.id)=+code_terms.rowid
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT ?3"
            }
        }
    }

    pub(super) fn passage_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Single => {
                "WITH top AS MATERIALIZED (
                    SELECT rowid AS id,bm25(code_passages,8,3,1) AS score
                    FROM code_passages WHERE code_passages MATCH ?2 ORDER BY score,id LIMIT ?3
                 )
                 SELECT CASE WHEN f.id IS NOT NULL THEN s.id END,c.id,CASE WHEN ?4 THEN c.body END FROM top t
                 LEFT JOIN code_chunk c ON c.id=t.id LEFT JOIN code_symbol s ON s.id=c.symbol
                 LEFT JOIN code_file f ON f.id=s.file AND f.project=?1 ORDER BY t.score,t.id"
            }
            Lookup::Local => {
                "SELECT s.id,c.id,CASE WHEN ?4 THEN c.body END FROM code_passages CROSS JOIN code_chunk c ON c.id=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND code_passages MATCH ?2
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT ?3"
            }
            Lookup::Scoped => {
                "SELECT s.id,c.id,CASE WHEN ?4 THEN c.body END FROM code_passages CROSS JOIN code_chunk c
                 ON c.project=?1 AND coalesce(c.fts,c.id)=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol
                 WHERE code_passages MATCH ?2
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT ?3"
            }
            Lookup::Mapped => {
                "SELECT s.id,c.id,CASE WHEN ?4 THEN c.body END FROM code_passages CROSS JOIN code_chunk c ON coalesce(c.fts,c.id)=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND code_passages MATCH ?2
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT ?3"
            }
        }
    }

    pub(super) fn name_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Single | Lookup::Local => {
                "SELECT s.id,s.name FROM code_names3 g CROSS JOIN code_symbol s ON s.id=+g.rowid
                 CROSS JOIN code_file f ON f.id=s.file
                 WHERE code_names3 MATCH ?1 AND instr(lower(s.qualified),lower(?2))>0
                 AND f.project=?3 ORDER BY length(s.qualified),s.id LIMIT 96"
            }
            Lookup::Scoped => {
                "SELECT s.id,s.name FROM code_names3 g CROSS JOIN code_symbol s
                 ON s.project=?3 AND coalesce(s.fts,s.id)=+g.rowid
                 WHERE code_names3 MATCH ?1 AND instr(lower(s.qualified),lower(?2))>0
                 ORDER BY length(s.qualified),s.id LIMIT 96"
            }
            Lookup::Mapped => {
                "SELECT s.id,s.name FROM code_names3 g CROSS JOIN code_symbol s ON coalesce(s.fts,s.id)=+g.rowid
                 CROSS JOIN code_file f ON f.id=s.file
                 WHERE code_names3 MATCH ?1 AND instr(lower(s.qualified),lower(?2))>0
                 AND f.project=?3 ORDER BY length(s.qualified),s.id LIMIT 96"
            }
        }
    }

    pub(super) fn documents(
        &self,
        blob: i64,
        path: &str,
        parsed: &ParsedFile,
    ) -> Result<Documents> {
        // Blob identity includes repository, grammar, working bytes and parser
        // version. A rename still needs new documents for the path tokens.
        let Some(file) = self
            .db
            .prepare_cached(
                "SELECT f.id FROM code_blob_ref r JOIN code_file f ON f.id=r.file
             WHERE r.blob=? AND f.path=? AND f.project<>? LIMIT 1",
            )?
            .query_row(params![blob, path, self.project], |r| r.get::<_, i64>(0))
            .optional()?
        else {
            return Ok(Documents::default());
        };
        // Both insertion loops follow deterministic parser order. Do not use
        // line numbers as keys: nested definitions can share the same span.
        let ids = |sql| -> Result<Vec<i64>> {
            Ok(self
                .db
                .prepare_cached(sql)?
                .query_map([file], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?)
        };
        let symbols = ids("SELECT coalesce(fts,id) FROM code_symbol WHERE file=? ORDER BY id")?;
        let chunks = ids(
            "SELECT coalesce(c.fts,c.id) FROM code_symbol s JOIN code_chunk c
            ON c.symbol=s.id WHERE s.file=? ORDER BY s.id,c.id",
        )?;
        ensure!(
            symbols.len() == parsed.symbols.len()
                && chunks.len() == parsed.symbols.iter().map(|s| s.chunks.len()).sum::<usize>(),
            "inconsistent shared code documents"
        );
        Ok(Documents {
            symbols: symbols.into_iter(),
            chunks: chunks.into_iter(),
        })
    }

    // Older accelerated snapshots and the standalone harness can lack
    // covering indexes until the next opt-in refresh.
    #[cfg(any(feature = "maxscore", feature = "lexical-bench"))]
    fn covered(&self) -> Result<bool> {
        Ok(self
            .db
            .prepare_cached(
                "SELECT count(*)=2 FROM sqlite_schema WHERE type='index'
            AND name IN ('code_max_owners','code_max_chunks')",
            )?
            .query_row([], |r| r.get(0))?)
    }

    #[cfg(any(feature = "maxscore", feature = "lexical-bench"))]
    fn ranked_ids(
        &self,
        _lookup: Lookup,
        passages: bool,
        query: &str,
        limit: usize,
    ) -> Result<Option<Vec<i64>>> {
        let mut timer = crate::IndexTimer::start();
        let stage = if passages {
            "lexical.passage"
        } else {
            "lexical.definition"
        };
        #[cfg(feature = "lexical-bench")]
        if let Some(engine) = self.lexical_bench {
            let ids = engine.rank(passages, query, limit)?;
            timer.lap(stage, ids.len());
            return Ok(Some(ids));
        }
        #[cfg(feature = "maxscore")]
        if let Some(cache) = self.lexical_accelerator() {
            if _lookup == Lookup::Single && !self.db.is_autocommit() {
                match cache.rank(self.db, passages, query, limit) {
                    Ok(Some(ranked)) => {
                        timer.record(stage, "maxscore", ranked.len(), 0);
                        return Ok(Some(ranked.into_iter().map(|(id, _)| id).collect()));
                    }
                    Ok(None) => {}
                    Err(_) => {
                        timer.record(stage, "error", 0, 0);
                        return Ok(None);
                    }
                }
            }
            timer.record(stage, "fallback", 0, 0);
        }
        Ok(None)
    }

    // Let FTS5 score all matches with one cursor. Reopening MATCH per
    // candidate repeats phrase statistics for every row, even with LIMIT.
    pub(super) fn definition_ids(&self, lookup: Lookup, query: &str) -> Result<Vec<i64>> {
        let limit = DEFINITION_LIMIT;
        #[cfg(feature = "partial-bench")]
        let limit = if self.partial.wide_lexical {
            4 * limit
        } else {
            limit
        };
        #[cfg(any(feature = "lexical-bench", feature = "maxscore"))]
        if let Some(ids) = self.ranked_ids(lookup, false, query, limit)? {
            let mut timer = crate::IndexTimer::start();
            let sql = if self.covered()? {
                "SELECT s.id FROM json_each(?1) j CROSS JOIN code_symbol s INDEXED BY code_max_owners ON s.id=j.value
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=?2 ORDER BY j.key"
            } else {
                "SELECT s.id FROM json_each(?1) j CROSS JOIN code_symbol s ON s.id=j.value
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=?2 ORDER BY j.key"
            };
            let mut stmt = self.db.prepare_cached(sql)?;
            let checked = stmt
                .query_map(params![serde_json::to_string(&ids)?, self.project], |r| {
                    r.get(0)
                })?
                .collect::<rusqlite::Result<Vec<i64>>>()?;
            ensure!(checked == ids, "definition snapshot mismatch");
            timer.lap("sqlite.definitions", checked.len());
            return Ok(checked);
        }
        let mut stmt = self.db.prepare_cached(self.definition_sql(lookup))?;
        let mut rows = stmt.query(params![self.project, query, limit as i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            if lookup == Lookup::Single && row.get_ref(0)? == rusqlite::types::ValueRef::Null {
                return self.definition_ids(Lookup::Local, query);
            }
            out.push(row.get(0)?);
        }
        Ok(out)
    }

    pub(super) fn passage_rows(
        &self,
        lookup: Lookup,
        query: &str,
        with_body: bool,
    ) -> Result<Vec<PassageRow>> {
        let limit = PASSAGE_LIMIT;
        #[cfg(feature = "partial-bench")]
        let limit = if self.partial.wide_lexical {
            4 * limit
        } else {
            limit
        };
        #[cfg(any(feature = "lexical-bench", feature = "maxscore"))]
        if let Some(ids) = self.ranked_ids(lookup, true, query, limit)? {
            let mut timer = crate::IndexTimer::start();
            let sql = match (self.covered()?, with_body) {
                (true, false) => "SELECT c.symbol,c.id,NULL
                 FROM json_each(?1) j CROSS JOIN code_chunk c INDEXED BY code_max_chunks ON c.id=j.value
                 CROSS JOIN code_symbol s INDEXED BY code_max_owners ON s.id=c.symbol
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=?2 AND NOT ?3 ORDER BY j.key",
                (true, true) => "SELECT c.symbol,c.id,c.body
                 FROM json_each(?1) j CROSS JOIN code_chunk c ON c.id=j.value
                 CROSS JOIN code_symbol s INDEXED BY code_max_owners ON s.id=c.symbol
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=?2 AND ?3 ORDER BY j.key",
                (false, _) => "SELECT c.symbol,c.id,CASE WHEN ?3 THEN c.body END
                 FROM json_each(?1) j CROSS JOIN code_chunk c ON c.id=j.value
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?2 ORDER BY j.key",
            };
            let mut stmt = self.db.prepare_cached(sql)?;
            let rows = stmt
                .query_map(
                    params![serde_json::to_string(&ids)?, self.project, with_body],
                    |r| {
                        Ok(PassageRow {
                            symbol: r.get(0)?,
                            chunk: r.get(1)?,
                            body: r.get(2)?,
                        })
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ensure!(
                rows.iter().map(|r| r.chunk).eq(ids),
                "passage snapshot mismatch"
            );
            timer.lap("sqlite.passages", rows.len());
            return Ok(rows);
        }
        let mut stmt = self.db.prepare_cached(self.passage_sql(lookup))?;
        let mut rows = stmt.query(params![self.project, query, limit as i64, with_body])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            if lookup == Lookup::Single && row.get_ref(0)? == rusqlite::types::ValueRef::Null {
                return self.passage_rows(Lookup::Local, query, with_body);
            }
            out.push(PassageRow {
                symbol: row.get(0)?,
                chunk: row.get(1)?,
                body: row.get(2)?,
            });
        }
        Ok(out)
    }
}

pub(super) struct PassageRow {
    pub symbol: i64,
    pub chunk: i64,
    pub body: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_terms_rank_once_without_writing_to_the_connection() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        migrate(&db)?;
        // Each individual bucket is rare, but their union covers half the
        // corpus. Include a more relevant hit in a different project.
        db.execute_batch(
            "INSERT INTO code_file VALUES(1,'main','src.rs','a'),(2,'other','src.rs','b');
             WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<10000)
             INSERT INTO code_symbol(id,file,project,name,qualified,kind,first_line,last_line,snippet,calls)
             SELECT i,1,'main','item','item','function',i,i,'common bucket'||(i%20),'[]' FROM ids;
             INSERT INTO code_symbol(id,file,project,name,qualified,kind,first_line,last_line,snippet,calls)
             VALUES(10001,2,'other','special','special','function',1,1,'common bucket0 bucket1','[]');
             INSERT INTO code_chunk(id,project,symbol,first_line,last_line,body,prefix)
             SELECT id,project,id,first_line,last_line,snippet,'' FROM code_symbol;
             INSERT INTO code_terms(rowid,symbol,path,body) SELECT id,name,'src',snippet FROM code_symbol;
             INSERT INTO code_passages(rowid,symbol,path,body) SELECT id,name,'src',snippet FROM code_symbol;
             -- Existing databases may still contain the vocabulary views
             -- created by older builds. Reads must not need a temp table.
             CREATE VIRTUAL TABLE code_terms_df USING fts5vocab(code_terms,'row');
             CREATE VIRTUAL TABLE code_passages_df USING fts5vocab(code_passages,'row');
             PRAGMA query_only=ON;",
        )?;
        let index = CodeIndex::new(&db, "main");
        let query = (0..10)
            .map(|i| format!("\"bucket{i}\""))
            .chain(std::iter::once("\"common\"".to_owned()))
            .collect::<Vec<_>>()
            .join(" OR ");
        // All matching buckets have the same document frequency except
        // the two also used in the other project.
        let expected = (1..=10000)
            .filter(|id| (2..10).contains(&(id % 20)))
            .take(600)
            .collect::<Vec<i64>>();
        assert_eq!(index.document_lookup()?, Lookup::Local);
        // Forcing Single simulates a project being added between lookup and
        // MATCH. Its top hit must not consume one of the caller's slots.
        for lookup in [
            Lookup::Local,
            Lookup::Scoped,
            Lookup::Mapped,
            Lookup::Single,
        ] {
            assert_eq!(index.definition_ids(lookup, &query)?, expected[..150]);
            for with_body in [false, true] {
                let rows = index.passage_rows(lookup, &query, with_body)?;
                assert_eq!(rows.len(), expected.len());
                for (row, &id) in rows.iter().zip(&expected) {
                    assert_eq!((row.symbol, row.chunk), (id, id));
                    assert_eq!(
                        row.body,
                        with_body.then(|| format!("common bucket{}", id % 20))
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn single_project_limit_preserves_ties_and_refills_orphan_slots() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        migrate(&db)?;
        db.execute_batch(
            "INSERT INTO code_file VALUES(1,'main','src.rs','a');
             WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<610)
             INSERT INTO code_symbol(id,file,project,name,qualified,kind,first_line,last_line,snippet,calls)
             SELECT i,1,'main','item','item','function',i,i,'common','[]' FROM ids;
             INSERT INTO code_chunk(id,project,symbol,first_line,last_line,body,prefix)
             SELECT id,'main',id,first_line,last_line,snippet,'' FROM code_symbol;
             INSERT INTO code_terms(rowid,symbol,path,body) SELECT id,name,'src',snippet FROM code_symbol;
             INSERT INTO code_passages(rowid,symbol,path,body) SELECT id,name,'src',snippet FROM code_symbol;"
        )?;
        let index = CodeIndex::new(&db, "main");
        assert_eq!(index.document_lookup()?, Lookup::Single);
        for start in [1, 2] {
            if start == 2 {
                db.execute("DELETE FROM code_symbol WHERE id=1", [])?;
            }
            assert_eq!(
                index.definition_ids(Lookup::Single, "common")?,
                (start..start + 150).collect::<Vec<_>>()
            );
            for body in [false, true] {
                let hits = index.passage_rows(Lookup::Single, "common", body)?;
                assert_eq!(hits.len(), 600);
                for (hit, id) in hits.iter().zip(start..) {
                    assert_eq!(
                        (hit.symbol, hit.chunk, hit.body.as_deref()),
                        (id, id, body.then_some("common"))
                    );
                }
            }
        }
        Ok(())
    }
}
