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
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lookup {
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
            Ok(Lookup::Local)
        } else if self.has_column("code_symbol", "project")?
            && self.has_column("code_chunk", "project")?
        {
            Ok(Lookup::Scoped)
        } else {
            Ok(Lookup::Mapped)
        }
    }

    pub(super) fn definition_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Local => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s ON s.id=+code_terms.rowid
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"
            }
            Lookup::Scoped => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s
                 ON s.project=? AND coalesce(s.fts,s.id)=+code_terms.rowid
                 WHERE code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"
            }
            Lookup::Mapped => {
                "SELECT s.id FROM code_terms CROSS JOIN code_symbol s ON coalesce(s.fts,s.id)=+code_terms.rowid
                 CROSS JOIN code_file f ON f.id=s.file WHERE f.project=? AND code_terms MATCH ?
                 ORDER BY bm25(code_terms,8,3,1),s.id LIMIT 150"
            }
        }
    }

    pub(super) fn passage_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Local => {
                "SELECT s.id,c.id,c.body FROM code_passages CROSS JOIN code_chunk c ON c.id=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND code_passages MATCH ?
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"
            }
            Lookup::Scoped => {
                "SELECT s.id,c.id,c.body FROM code_passages CROSS JOIN code_chunk c
                 ON c.project=? AND coalesce(c.fts,c.id)=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol
                 WHERE code_passages MATCH ?
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"
            }
            Lookup::Mapped => {
                "SELECT s.id,c.id,c.body FROM code_passages CROSS JOIN code_chunk c ON coalesce(c.fts,c.id)=+code_passages.rowid
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND code_passages MATCH ?
                 ORDER BY bm25(code_passages,8,3,1),c.id LIMIT 600"
            }
        }
    }

    pub(super) fn name_sql(&self, lookup: Lookup) -> &'static str {
        match lookup {
            Lookup::Local => {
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

    pub(super) fn definition_ids(&self, lookup: Lookup, query: &str) -> Result<Vec<i64>> {
        if let Some(ids) = self.selective_definitions(lookup, query)? {
            return Ok(ids);
        }
        let mut stmt = self.db.prepare_cached(self.definition_sql(lookup))?;
        Ok(stmt
            .query_map(params![self.project, query], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(super) fn passage_rows(
        &self,
        lookup: Lookup,
        query: &str,
        with_body: bool,
    ) -> Result<Vec<PassageRow>> {
        if let Some(rows) = self.selective_passages(lookup, query, with_body)? {
            return Ok(rows);
        }
        let sql = self.passage_sql(lookup);
        let light;
        let sql = if with_body {
            sql
        } else {
            light = sql.replacen("c.id,c.body FROM", "c.id,NULL FROM", 1);
            light.as_str()
        };
        let mut stmt = self.db.prepare_cached(sql)?;
        let mut rows = stmt.query(params![self.project, query])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(PassageRow {
                symbol: row.get(0)?,
                chunk: row.get(1)?,
                body: row.get(2)?,
            });
        }
        Ok(out)
    }

    fn selective_definitions(&self, lookup: Lookup, query: &str) -> Result<Option<Vec<i64>>> {
        let Some(plan) = self.selective_plan("code_terms", query, 150)? else {
            return Ok(None);
        };
        self.fill_rare("code_terms", &plan.rare)?;
        let sql = match lookup {
            Lookup::Local => {
                "SELECT s.id, bm25(code_terms,8,3,1) FROM temp.code_rare
                 CROSS JOIN code_terms ON code_terms.rowid=temp.code_rare.id
                 CROSS JOIN code_symbol s ON s.id=temp.code_rare.id
                 CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND code_terms MATCH ?2
                 ORDER BY 2, s.id LIMIT 150"
            }
            Lookup::Scoped => {
                "SELECT s.id, bm25(code_terms,8,3,1) FROM temp.code_rare
                 CROSS JOIN code_symbol s ON s.project=?1 AND coalesce(s.fts,s.id)=temp.code_rare.id
                 CROSS JOIN code_terms ON code_terms.rowid=temp.code_rare.id
                 WHERE code_terms MATCH ?2
                 ORDER BY 2, s.id LIMIT 150"
            }
            Lookup::Mapped => {
                "SELECT s.id, bm25(code_terms,8,3,1) FROM temp.code_rare
                 CROSS JOIN code_terms ON code_terms.rowid=temp.code_rare.id
                 CROSS JOIN code_symbol s ON coalesce(s.fts,s.id)=temp.code_rare.id
                 CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND code_terms MATCH ?2
                 ORDER BY 2, s.id LIMIT 150"
            }
        };
        let mut stmt = self.db.prepare_cached(sql)?;
        let rows = stmt
            .query_map(params![self.project, query], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !plan.accepts(&rows) {
            return Ok(None);
        }
        Ok(Some(rows.into_iter().map(|(id, _)| id).collect()))
    }

    fn selective_passages(
        &self,
        lookup: Lookup,
        query: &str,
        with_body: bool,
    ) -> Result<Option<Vec<PassageRow>>> {
        let Some(plan) = self.selective_plan("code_passages", query, 600)? else {
            return Ok(None);
        };
        self.fill_rare("code_passages", &plan.rare)?;
        let body = if with_body { "c.body" } else { "NULL" };
        let sql = match lookup {
            Lookup::Local => format!(
                "SELECT s.id, c.id, {body}, bm25(code_passages,8,3,1) FROM temp.code_rare
                 CROSS JOIN code_passages ON code_passages.rowid=temp.code_rare.id
                 CROSS JOIN code_chunk c ON c.id=temp.code_rare.id
                 CROSS JOIN code_symbol s ON s.id=c.symbol
                 CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND code_passages MATCH ?2
                 ORDER BY 4, c.id LIMIT 600"
            ),
            Lookup::Scoped => format!(
                "SELECT s.id, c.id, {body}, bm25(code_passages,8,3,1) FROM temp.code_rare
                 CROSS JOIN code_chunk c ON c.project=?1 AND coalesce(c.fts,c.id)=temp.code_rare.id
                 CROSS JOIN code_symbol s ON s.id=c.symbol
                 CROSS JOIN code_passages ON code_passages.rowid=temp.code_rare.id
                 WHERE code_passages MATCH ?2
                 ORDER BY 4, c.id LIMIT 600"
            ),
            Lookup::Mapped => format!(
                "SELECT s.id, c.id, {body}, bm25(code_passages,8,3,1) FROM temp.code_rare
                 CROSS JOIN code_passages ON code_passages.rowid=temp.code_rare.id
                 CROSS JOIN code_chunk c ON coalesce(c.fts,c.id)=temp.code_rare.id
                 CROSS JOIN code_symbol s ON s.id=c.symbol
                 CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND code_passages MATCH ?2
                 ORDER BY 4, c.id LIMIT 600"
            ),
        };
        let mut stmt = self.db.prepare(&sql)?;
        let scored = stmt
            .query_map(params![self.project, query], |r| {
                Ok((
                    PassageRow {
                        symbol: r.get(0)?,
                        chunk: r.get(1)?,
                        body: r.get(2)?,
                    },
                    r.get::<_, f64>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !plan.accepts_scores(scored.iter().map(|(_, score)| *score)) {
            return Ok(None);
        }
        Ok(Some(scored.into_iter().map(|(row, _)| row).collect()))
    }

    fn selective_plan(&self, table: &str, query: &str, limit: usize) -> Result<Option<Selective>> {
        if std::env::var_os("MEMORA_INDEX_FTS_FULL").is_some() {
            return Ok(None);
        }
        let Some(terms) = simple_terms(query) else {
            return Ok(None);
        };
        if !self.ensure_df(table)? {
            return Ok(None);
        }
        let mut frequencies = Vec::new();
        for term in terms {
            let Some(stem) = self.stem_term(term)? else {
                return Ok(None);
            };
            let df = self.document_frequency(table, &stem)?;
            if df > 0 {
                frequencies.push((term, df));
            }
        }
        // A term below the absolute cutoff cannot be common, so rare-only
        // queries skip the corpus count and keep the original BM25 scan.
        if !frequencies.iter().any(|(_, df)| *df >= 256) {
            return Ok(None);
        }
        // FTS5 keeps one docsize row per document, so this count stays current
        // without scanning the virtual table on every mixed-term query.
        let docs =
            self.db
                .query_row(&format!("SELECT count(*) FROM {table}_docsize"), [], |r| {
                    r.get::<_, i64>(0)
                })?;
        if docs <= 0 {
            return Ok(None);
        }
        let mut rare = Vec::new();
        let mut bound = 0.0;
        let mut common = 0usize;
        for (term, df) in frequencies {
            if is_common(df, docs) {
                common += 1;
                bound += idf(docs, df) * 2.2;
            } else {
                rare.push(term);
            }
        }
        if rare.is_empty() || common == 0 {
            return Ok(None);
        }
        Ok(Some(Selective {
            rare: rare
                .into_iter()
                .map(|term| format!("\"{term}\""))
                .collect::<Vec<_>>()
                .join(" OR "),
            bound,
            limit,
        }))
    }

    fn ensure_df(&self, table: &str) -> Result<bool> {
        let vocab = format!("{table}_df");
        if self
            .db
            .prepare("SELECT 1 FROM sqlite_master WHERE name=?1")?
            .exists([&vocab])?
        {
            return Ok(true);
        }
        if self.db.is_readonly(rusqlite::MAIN_DB)? {
            return Ok(false);
        }
        // The vocabulary view is derived from the FTS table and stays current
        // as postings change. Search falls back to the full BM25 scan if the
        // connection cannot create it.
        match self.db.execute_batch(&format!(
            "CREATE VIRTUAL TABLE IF NOT EXISTS {vocab} USING fts5vocab({table}, 'row')"
        )) {
            Ok(()) => Ok(true),
            Err(_) => Ok(false),
        }
    }

    fn document_frequency(&self, table: &str, stem: &str) -> Result<i64> {
        Ok(self
            .db
            .prepare_cached(&format!(
                "SELECT coalesce((SELECT doc FROM {table}_df WHERE term=?1), 0)"
            ))?
            .query_row([stem], |r| r.get(0))?)
    }

    fn stem_term(&self, term: &str) -> Result<Option<String>> {
        self.db.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS temp.memora_stem
                USING fts5(x, tokenize='porter unicode61');
             CREATE VIRTUAL TABLE IF NOT EXISTS temp.memora_stem_df
                USING fts5vocab(memora_stem, 'row');
             DELETE FROM temp.memora_stem;",
        )?;
        self.db.execute(
            "INSERT INTO temp.memora_stem(rowid, x) VALUES (1, ?1)",
            [term],
        )?;
        let stems = self
            .db
            .prepare("SELECT term FROM temp.memora_stem_df")?
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok((stems.len() == 1).then(|| stems.into_iter().next().unwrap()))
    }

    fn fill_rare(&self, table: &str, rare: &str) -> Result<()> {
        self.db.execute_batch(
            "CREATE TEMP TABLE IF NOT EXISTS code_rare(id INTEGER PRIMARY KEY);
             DELETE FROM temp.code_rare;",
        )?;
        self.db.execute(
            &format!(
                "INSERT INTO temp.code_rare(id) SELECT rowid FROM {table} WHERE {table} MATCH ?1"
            ),
            [rare],
        )?;
        Ok(())
    }
}

pub(super) struct PassageRow {
    pub symbol: i64,
    pub chunk: i64,
    pub body: Option<String>,
}

struct Selective {
    rare: String,
    bound: f64,
    limit: usize,
}

impl Selective {
    fn accepts(&self, rows: &[(i64, f64)]) -> bool {
        self.accepts_scores(rows.iter().map(|(_, score)| *score))
    }

    fn accepts_scores(&self, scores: impl IntoIterator<Item = f64>) -> bool {
        let scores = scores.into_iter().collect::<Vec<_>>();
        scores.len() == self.limit
            && scores
                .last()
                .is_some_and(|score| score.is_finite() && *score < -self.bound - 1e-9)
    }
}

fn simple_terms(query: &str) -> Option<Vec<&str>> {
    if query.is_empty()
        || query.contains('(')
        || query.contains(':')
        || query.contains(" AND ")
        || query.contains('*')
    {
        return None;
    }
    let mut terms = Vec::new();
    for part in query.split(" OR ") {
        let term = part.strip_prefix('"')?.strip_suffix('"')?;
        if term.is_empty() || term.contains('"') {
            return None;
        }
        terms.push(term);
    }
    (terms.len() >= 2).then_some(terms)
}

fn is_common(df: i64, docs: i64) -> bool {
    // Keep moderately frequent terms in the rare candidate set. Only terms
    // that are both widespread and a large share of the corpus skip BM25.
    docs >= 512 && df >= 256 && df.saturating_mul(8) >= docs
}

fn idf(docs: i64, df: i64) -> f64 {
    let value = (((docs - df) as f64 + 0.5) / (df as f64 + 0.5)).ln();
    if value > 1e-6 { value } else { 1e-6 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CodeIndex;
    use std::{fs, path::Path, process::Command};

    fn git(root: &Path, args: &[&str]) {
        assert!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }

    #[test]
    fn selective_bm25_keeps_the_full_match_order() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        git(&root, &["init", "-q"]);
        for i in 0..5200 {
            let rare = if i < 600 {
                "rarealpha"
            } else if i < 800 {
                "rarebeta"
            } else {
                "plain"
            };
            fs::write(
                root.join(format!("task{i}.rs")),
                format!("fn task_{i}() {{ commonword {{ {rare}(); }} }}\n"),
            )?;
        }
        git(&root, &["add", "."]);
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        let lookup = index.document_lookup()?;
        let query = "\"rarealpha\" OR \"rarebeta\" OR \"commonword\"";
        let full = {
            let mut stmt = db.prepare(index.definition_sql(lookup))?;
            stmt.query_map(params![index.project, query], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let selected = index
            .selective_definitions(lookup, query)?
            .expect("common and rare terms should take the candidate path");
        assert_eq!(selected, full);
        assert_eq!(selected.len(), 150);
        assert_eq!(index.definition_ids(lookup, query)?, full);
        assert!(
            index
                .selective_definitions(lookup, "\"rarealpha\" OR \"rarebeta\"")?
                .is_none()
        );

        let full_passages = {
            let mut stmt = db.prepare(index.passage_sql(lookup))?;
            stmt.query_map(params![index.project, query], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let selected_passages = index
            .selective_passages(lookup, query, false)?
            .expect("common and rare terms should take the candidate path")
            .into_iter()
            .map(|row| (row.symbol, row.chunk))
            .collect::<Vec<_>>();
        assert_eq!(selected_passages, full_passages);
        assert_eq!(selected_passages.len(), 600);
        Ok(())
    }
}
