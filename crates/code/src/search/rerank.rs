//! Bounded, model-free reranking. BM25 scores are comparable only within a
//! field. Keep four independent lists and normalize each against its winner.
use super::{Candidate, CodeIndex, Scores, lexical_views};
use anyhow::Result;
use rusqlite::params;

// Prevent round-off or near-tied vectors from spanning the full score range.
const MIN_SPREAD: f32 = 0.05;
const COLUMNS: [&str; 4] = ["signature", "implementation", "calls", "documentation"];

#[derive(Default)]
pub(super) struct Fields([f32; COLUMNS.len()]);

impl Fields {
    fn support(&self) -> f32 {
        // Count a repeated term in correlated fields with diminishing returns.
        self.0.iter().map(|v| v * v).sum::<f32>().sqrt()
    }
}

// Only the top matches survive each independent field ranking. Keep these
// small lists until the corresponding branch has established its intent.
#[derive(Default, Debug, PartialEq)]
pub(super) struct FieldVotes([Vec<(i64, f32)>; COLUMNS.len()]);

impl FieldVotes {
    pub(super) fn apply(&self, scores: &mut Scores) {
        for (i, field) in self.0.iter().enumerate() {
            let mut best = 0_f32;
            for (rank, &(id, score)) in field.iter().enumerate() {
                best = best.max(score);
                if best > 0. {
                    scores.entry(id).or_default().fields.0[i] =
                        score / best * super::recall::rr(rank + 1);
                }
            }
        }
    }
}

impl CodeIndex<'_> {
    pub(super) fn field_votes<const N: usize>(
        &self,
        queries: [&str; N],
    ) -> Result<[FieldVotes; N]> {
        let mut output = std::array::from_fn(|_| FieldVotes::default());
        if queries.iter().all(|q| q.is_empty())
            || !self
                .db
                .prepare_cached("SELECT 1 FROM sqlite_schema WHERE name='code_functions'")?
                .exists([])?
        {
            return Ok(output);
        }
        let _snapshot = self
            .db
            .is_autocommit()
            .then(|| self.db.unchecked_transaction())
            .transpose()?;
        let single = self.document_lookup()? == crate::postings::Lookup::Single;
        let mut valid = self.db.prepare_cached(
            "SELECT 1 FROM code_symbol WHERE project=?1 AND id=?2 AND fts IS NULL",
        )?;
        let mut stmt = self.db.prepare_cached(
            "SELECT s.id, -bm25(code_functions) AS relevance
             FROM code_functions CROSS JOIN code_symbol s
             ON coalesce(s.fts,s.id)=+code_functions.rowid
             WHERE s.project=?1 AND code_functions MATCH ?2
             ORDER BY relevance DESC,s.id LIMIT 64",
        )?;
        for (i, field) in COLUMNS.iter().enumerate() {
            let shared = if single && queries.iter().all(|q| !q.is_empty()) {
                lexical_views::Scores::<N>::collect(
                    self.db,
                    lexical_views::Source::Field(field),
                    &queries,
                )?
            } else {
                None
            };
            for (view, query) in queries.iter().enumerate() {
                if query.is_empty() {
                    continue;
                }
                let hits = &mut output[view].0[i];
                if let Some(rankings) = &shared {
                    for (id, score) in rankings.ranked(view, 64) {
                        if valid.exists(params![self.project, id])? {
                            hits.push((id, -score as f32));
                            if hits.len() == 64 {
                                break;
                            }
                        }
                    }
                } else {
                    let mut rows =
                        stmt.query(params![self.project, format!("{field} : ({query})")])?;
                    while let Some(row) = rows.next()? {
                        hits.push((row.get(0)?, row.get(1)?));
                    }
                }
            }
        }
        Ok(output)
    }
}

/// Calibrate semantic separation against the top neighbours in this query.
/// A flat neighbourhood or incomplete index leaves lexical votes intact.
#[derive(Default)]
pub(super) struct Reranker {
    floor: f32,
    spread: f32,
    confidence: f32,
}

impl Reranker {
    pub(super) fn new(scores: &Scores, confidence: f32) -> Self {
        if confidence == 0. {
            return Self::default();
        }
        let mut head = scores
            .values()
            .filter_map(|c| c.similarity)
            .collect::<Vec<_>>();
        if head.len() > 10 {
            head.select_nth_unstable_by(10, |a, b| b.total_cmp(a));
            head.truncate(10);
        }
        let best = head.iter().copied().fold(0_f32, f32::max);
        let floor = head.iter().copied().fold(best, f32::min);
        Self {
            floor,
            spread: best - floor,
            confidence,
        }
    }

    pub(super) fn score(&self, c: &Candidate, lexical: f32) -> f32 {
        let fields = c.fields.support() / (COLUMNS.len() as f32).sqrt();
        // Full definition, passage and field matches often repeat the same
        // tokens. Pool them when semantic evidence can discriminate. Keep
        // exact names, literals, anchors and user hints outside this pool.
        let strength = self.confidence * (self.spread / MIN_SPREAD).min(1.);
        let text = lexical + fields - strength * lexical.min(fields);
        let semantic = c.similarity.map_or(0., |s| {
            (s - self.floor).max(0.) / self.spread.max(MIN_SPREAD)
        });
        text + self.confidence * (semantic + semantic * semantic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_fields_match_independent_queries_and_filtered_sql() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        crate::postings::migrate(&db)?;
        db.execute_batch(
            "INSERT INTO code_file VALUES(1,'repo','worker.rs','hash');
             WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<90)
             INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,project)
             SELECT i,1,'save','save','function',i,i,'','',0,'repo' FROM ids;
             INSERT INTO code_functions(rowid,signature,implementation,calls,documentation)
             SELECT id,'save',CASE WHEN id%2 THEN 'open file' ELSE 'save file' END,
                    'open',CASE WHEN id=90 THEN 'reset' ELSE 'file' END FROM code_symbol;
             INSERT INTO code_functions(rowid,signature) VALUES(0,'save save');",
        )?;
        let index = CodeIndex::new(&db, "repo");
        let queries = [
            r#""file" OR "save""#,
            r#""file" OR "open" OR "reset" OR "save""#,
        ];
        let expected = index.field_votes(queries)?;
        assert_ne!(expected[0], expected[1]);
        assert_eq!(expected[0].0[0].len(), 64);
        assert_eq!(expected[0].0[0][0].0, 1);
        for (query, votes) in queries.into_iter().zip(&expected) {
            assert_eq!(&index.field_votes([query])?[0], votes);
        }
        // A large rowid gap forces the SQL fallback even in a single project.
        db.execute_batch(
            "INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,project)
             VALUES(300000,1,'unused','unused','function',91,91,'','',0,'repo');",
        )?;
        assert_eq!(index.field_votes(queries)?, expected);
        // A sibling checkout can reuse a document without inheriting other IDs.
        db.execute_batch(
            "INSERT INTO code_file VALUES(2,'peer','worker.rs','hash');
             INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,project,fts)
             VALUES(91,2,'save','save','function',1,1,'','',0,'peer',1);",
        )?;
        assert_eq!(index.field_votes(queries)?, expected);
        let peer = CodeIndex::new(&db, "peer");
        for votes in peer.field_votes(queries)? {
            let mut scores = Scores::new();
            votes.apply(&mut scores);
            assert_eq!(scores.keys().copied().collect::<Vec<_>>(), [91]);
        }
        Ok(())
    }

    #[test]
    fn ties_and_partial_coverage_cannot_manufacture_a_strong_vote() {
        let mut scores = Scores::new();
        for i in 1..=12 {
            scores.entry(i).or_default().similarity = Some(0.6);
        }
        let tied = Reranker::new(&scores, 1.);
        assert_eq!(tied.score(&scores[&1], 0.3), 0.3);
        scores.get_mut(&2).unwrap().similarity = Some(0.8);
        let full = Reranker::new(&scores, 1.);
        let partial = Reranker::new(&scores, 0.1);
        assert!(full.score(&scores[&2], 0.) > full.score(&scores[&1], 1.));
        assert!(partial.score(&scores[&2], 0.) < partial.score(&scores[&1], 1.));
    }

    #[test]
    fn independent_fields_break_lexical_ties_without_a_model() {
        let ranker = Reranker::default();
        let mut single = Candidate::default();
        single.fields.0[0] = 1.;
        let mut multiple = Candidate::default();
        multiple.fields.0 = [1., 0., 1., 0.];
        assert!(ranker.score(&multiple, 1.) > ranker.score(&single, 1.));
    }
}
