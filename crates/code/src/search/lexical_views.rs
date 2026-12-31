//! Share the FTS5 contribution of a phrase between OR-only lexical views.
//! Keep SQLite's tokenizer, document frequencies and length normalization.
use anyhow::Result;
use rusqlite::Connection;
use std::collections::BTreeMap;

// Bound scratch space independently of the largest (possibly sparse) rowid.
// Wider ranges and shared worktrees use the original filtered MATCH queries.
const MAX_SPAN: usize = 256 * 1024;

pub(super) enum Source<'a> {
    Definitions,
    Field(&'a str),
}

pub(super) struct Scores<const N: usize> {
    first: i64,
    rows: Vec<[f64; N]>,
}

impl<const N: usize> Scores<N> {
    // Input consists only of sorted, quoted terms/phrases generated locally.
    // Repeated occurrences must add their contribution in the same order as
    // MATCH, including multiple senses that stem to the same token.
    pub(super) fn collect(
        db: &Connection,
        source: Source<'_>,
        views: &[impl AsRef<str>],
    ) -> Result<Option<Self>> {
        if views.len() > N {
            return Ok(None);
        }
        let mut clauses = BTreeMap::<&str, Vec<usize>>::new();
        for (i, view) in views.iter().enumerate() {
            // Sort the original words, not the quoted representation. A space
            // in a longer phrase sorts before a closing double quote.
            let mut previous = "";
            for clause in view.as_ref().split(" OR ") {
                let Some(word) = clause.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
                    return Ok(None);
                };
                if word < previous || word.contains('"') {
                    return Ok(None);
                }
                previous = word;
                clauses.entry(word).or_default().push(i);
            }
        }
        let (first, last): (i64, i64) = db.query_row(
            "SELECT coalesce((SELECT min(id) FROM code_symbol),0),
                    coalesce((SELECT max(id) FROM code_symbol),0)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let span = first.abs_diff(last);
        if span >= MAX_SPAN as u64 {
            return Ok(None);
        }
        let mut rows = vec![[0.; N]; span as usize + 1];
        let (sql, prefix) = match source {
            Source::Definitions => (
                "SELECT rowid,bm25(code_terms) FROM code_terms WHERE code_terms MATCH ?1",
                String::new(),
            ),
            Source::Field(field) => (
                "SELECT rowid,bm25(code_functions) FROM code_functions WHERE code_functions MATCH ?1",
                format!("{field} : "),
            ),
        };
        let mut statement = db.prepare_cached(sql)?;
        for (word, indices) in clauses {
            let clause = format!("{prefix}\"{word}\"");
            let mut hits = statement.query([clause])?;
            while let Some(hit) = hits.next()? {
                let id: i64 = hit.get(0)?;
                if !(first..=last).contains(&id) {
                    continue;
                }
                let score: f64 = hit.get(1)?;
                let row = &mut rows[(id - first) as usize];
                for &i in &indices {
                    row[i] += score;
                }
            }
        }
        Ok(Some(Self { first, rows }))
    }

    // Select the head in linear time. A hole, test or non-function can force
    // hydration past it. Keep every remaining match available in score order.
    pub(super) fn ranked(
        &self,
        view: usize,
        limit: usize,
    ) -> impl Iterator<Item = (i64, f64)> + use<N> {
        let mut hits: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row[view] != 0.)
            .map(|(i, row)| (self.first + i as i64, row[view]))
            .collect();
        let compare = |a: &(i64, f64), b: &(i64, f64)| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0));
        let head = limit.saturating_mul(2);
        let mut rest = if hits.len() > head {
            hits.select_nth_unstable_by(head, compare);
            hits.split_off(head)
        } else {
            Vec::new()
        };
        hits.sort_unstable_by(compare);
        hits.into_iter().chain(
            std::iter::once_with(move || {
                rest.sort_unstable_by(compare);
                rest
            })
            .flatten(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contributions_match_fts_with_phrases_stems_duplicates_and_ties() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("CREATE TABLE code_symbol(id INTEGER PRIMARY KEY);
            CREATE VIRTUAL TABLE code_terms USING fts5(symbol,body,tokenize='porter unicode61');
            CREATE VIRTUAL TABLE code_functions USING fts5(signature,implementation,tokenize='porter unicode61');
            INSERT INTO code_terms(rowid,symbol,body) VALUES
            (11,'open','open file 缓存'),(12,'open','open file 缓存'),
            (15,'opening files','file open'),(16,'file','missing'),(17,'refresh','stale');
            INSERT INTO code_symbol SELECT rowid FROM code_terms;
            INSERT INTO code_functions(rowid,signature,implementation) SELECT rowid,* FROM code_terms;")?;
        let views = [
            r#""file" OR "open" OR "open file" OR "opening" OR "缓存""#,
            r#""open" OR "open" OR "open file" OR "unseen""#,
            r#""absent""#,
        ];
        for (table, source, field) in [
            ("code_terms", Source::Definitions, ""),
            (
                "code_functions",
                Source::Field("implementation"),
                "implementation : ",
            ),
        ] {
            let scores = Scores::<3>::collect(&db, source, &views)?.unwrap();
            for (i, view) in views.iter().enumerate() {
                let expected = db
                    .prepare(&format!(
                        "SELECT rowid,bm25({table}) FROM {table}
                    WHERE {table} MATCH ? ORDER BY 2,1"
                    ))?
                    .query_map([format!("{field}({view})")], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                assert_eq!(scores.ranked(i, 1).collect::<Vec<_>>(), expected);
            }
        }
        Ok(())
    }

    #[test]
    fn sparse_rowids_and_unsupported_expressions_fall_back() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_symbol(id INTEGER PRIMARY KEY);
            INSERT INTO code_symbol VALUES(-1),(9223372036854775807);",
        )?;
        for view in [r#""word""#, r#""a" AND "b""#, r#""z" OR "a""#] {
            assert!(Scores::<1>::collect(&db, Source::Definitions, &[view])?.is_none());
        }
        Ok(())
    }
}
