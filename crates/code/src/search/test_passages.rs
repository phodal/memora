//! Lexical recall in the indexed test passages. General code search mixes
//! implementation, caller and test evidence, which can crowd out the tests.
use super::*;

#[derive(Debug)]
pub(crate) struct TestPassage {
    pub path: String,
    pub digest: String,
    pub declaration: (usize, usize),
    pub passage: (usize, usize),
}

impl CodeIndex<'_> {
    pub(crate) fn test_passages(&self, task: &str, limit: usize) -> Result<Vec<TestPassage>> {
        let request = Query::parse(task);
        // A request can name a test before asking about the implementation
        // described by a later question clause. `anchor_end` preserves that
        // explicit test scope even when the final intent is implementation.
        if !intent::explicit_test_scope(task)
            || starts_with_ambiguous_test_predicate(&request.prose)
        {
            return Ok(Vec::new());
        }
        let fts_terms = query(&request.retrieval);
        if fts_terms.is_empty() {
            return Ok(Vec::new());
        }
        // A test request often contains a concrete API name in otherwise
        // descriptive prose. Give passages whose body contains an indexed
        // symbol from the request a deterministic tie-break ahead of generic
        // English matches such as "before" or "results".
        let mut identifier_terms = BTreeSet::new();
        let mut seen_words = BTreeSet::new();
        let mut symbol_exists = self.db.prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=?1 AND s.name=?2 COLLATE NOCASE)",
        )?;
        for word in request
            .retrieval
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|word| word.len() >= 3)
        {
            let folded = word.to_ascii_lowercase();
            if !seen_words.insert(folded.clone()) {
                continue;
            }
            if symbol_exists
                .query_row(params![self.project, word], |row| row.get::<_, i64>(0))
                .ok()
                == Some(1)
            {
                identifier_terms.insert(folded);
            }
        }
        let behavior_terms = query_terms(&terms(&request.retrieval))
            .filter(|word| word.len() >= 3)
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let requested = behavior_groups(behavior_terms.iter().map(String::as_str));
        // Use the same field weights as general passage retrieval. The
        // passage index has several chunks per test, so scan ranked pages and
        // deduplicate symbols before applying the candidate limit.
        let mut passages_stmt = self.db.prepare_cached(
            "SELECT s.id,f.path,f.digest,s.first_line,s.last_line,c.first_line,c.last_line,s.name,c.body
             FROM code_passages
             CROSS JOIN code_chunk c
               ON c.project=?1 AND coalesce(c.fts,c.id)=+code_passages.rowid
             CROSS JOIN code_symbol s ON s.id=c.symbol AND s.is_test=1
             CROSS JOIN code_file f ON f.id=s.file AND f.project=?1
             WHERE code_passages MATCH ?2
             ORDER BY bm25(code_passages,8,3,1),c.id
             LIMIT ?3 OFFSET ?4",
        )?;
        let direct_path = request.source.files.values().any(|direct| *direct);
        let mut seen = BTreeSet::new();
        let mut tests = Vec::new();
        let mut direct = Vec::new();
        let page_size = limit.saturating_mul(4).clamp(1, 128) as i64;
        let mut offset = 0_i64;
        loop {
            let mut rows =
                passages_stmt.query(params![self.project, fts_terms, page_size, offset])?;
            let mut fetched = 0_i64;
            let Some(mut row) = rows.next()? else {
                break;
            };
            loop {
                fetched += 1;
                let path: String = row.get(1)?;
                if !request.excludes(&path)
                    && request.source.preferred_with_tests(&path, true, true)
                    && (!direct_path || request.source.files.get(&path) == Some(&true))
                    && seen.insert(row.get::<_, i64>(0)?)
                {
                    let passage = TestPassage {
                        path,
                        digest: row.get(2)?,
                        declaration: (
                            row.get::<_, u32>(3)? as usize,
                            row.get::<_, u32>(4)? as usize,
                        ),
                        passage: (
                            row.get::<_, u32>(5)? as usize,
                            row.get::<_, u32>(6)? as usize,
                        ),
                    };
                    let name: String = row.get(7)?;
                    let body: String = row.get(8)?;
                    let body = body.to_ascii_lowercase();
                    let identifier_hits = identifier_terms
                        .iter()
                        .filter(|term| body.contains(term.as_str()))
                        .count();
                    let behavior_hits = behavior_terms
                        .iter()
                        .filter(|term| body.contains(term.as_str()))
                        .count();
                    let related = if requested == 0 {
                        0
                    } else {
                        (requested & behavior_groups(query_terms(&terms(&name)))).count_ones()
                    };
                    // SQL already supplies stable BM25 order for equal matches.
                    direct.push(((identifier_hits, related, behavior_hits), passage));
                }
                let Some(next) = rows.next()? else {
                    break;
                };
                row = next;
            }
            if fetched < page_size {
                break;
            }
            offset += fetched;
        }

        direct.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
        tests.extend(direct.into_iter().take(limit).map(|(_, passage)| passage));

        // A test question often describes the production behavior rather than
        // the test function's own name. If the indexed graph has a resolved
        // test -> production call, use that edge as an independent candidate
        // source. This is deliberately a fallback after the direct passage
        // query, and it never turns an unresolved spelling into a relation.
        let remaining = limit.saturating_sub(tests.len());
        if remaining == 0 {
            return Ok(tests);
        }
        let related = self.related_test_passages(&request, remaining, &seen)?;
        tests.extend(related);
        Ok(tests)
    }

    fn related_test_passages(
        &self,
        request: &Query<'_>,
        limit: usize,
        seen: &BTreeSet<i64>,
    ) -> Result<Vec<TestPassage>> {
        let normalized = terms(request.retrieval.as_ref());
        let mut words = query_terms(&normalized)
            .filter(|word| word.len() >= 3 && !function_word(word))
            .map(str::to_ascii_lowercase)
            .collect::<BTreeSet<_>>();
        // Keep the query bounded and deterministic. The direct passage search
        // still handles long prose, while graph expansion only needs a small
        // set of behavior-bearing terms.
        words.retain(|word| word.len() <= 64);
        let mut passages = Vec::new();
        let mut found = seen.clone();
        for word in words.into_iter().take(12) {
            let pattern = format!("%{word}%");
            let mut stmt = self.db.prepare_cached(
                "SELECT ts.id,tf.path,tf.digest,ts.first_line,ts.last_line,
                        ts.first_line,ts.last_line,
                        CASE WHEN lower(target.name)=?2 THEN 0 ELSE 1 END
                 FROM code_call c
                 JOIN code_symbol ts ON ts.id=c.caller AND ts.is_test=1
                 JOIN code_symbol target ON target.id=c.target AND target.is_test=0
                 JOIN code_file tf ON tf.id=ts.file AND tf.project=?1
                 WHERE lower(target.name) LIKE ?3 OR lower(target.qualified) LIKE ?3
                 ORDER BY CASE WHEN lower(target.name)=?2 THEN 0 ELSE 1 END,
                          coalesce(c.confidence,0.0) DESC,ts.id
                 LIMIT ?4",
            )?;
            let mut rows = stmt.query(params![self.project, word, pattern, limit as i64])?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                let path: String = row.get(1)?;
                if !found.insert(id)
                    || request.excludes(&path)
                    || !request.source.preferred_with_tests(&path, true, true)
                    || (request.source.files.values().any(|direct| *direct)
                        && request.source.files.get(&path) != Some(&true))
                {
                    continue;
                }
                passages.push(TestPassage {
                    path,
                    digest: row.get(2)?,
                    declaration: (
                        row.get::<_, u32>(3)? as usize,
                        row.get::<_, u32>(4)? as usize,
                    ),
                    passage: (
                        row.get::<_, u32>(5)? as usize,
                        row.get::<_, u32>(6)? as usize,
                    ),
                });
                if passages.len() >= limit {
                    return Ok(passages);
                }
            }
        }
        Ok(passages)
    }
}

// Match whole words on both sides. A test named "out_of_order" should
// receive no boost for an unrelated query containing "preorder".
fn behavior_groups<'a>(words: impl Iterator<Item = &'a str>) -> u8 {
    const ORDERING: u8 = 1;
    const FILTERING: u8 = 2;
    words.fold(0, |groups, word| {
        groups
            | match word {
                "before" | "after" | "earlier" | "later" | "order" | "sequence" => ORDERING,
                "discard" | "remove" | "drop" | "filter" => FILTERING,
                _ => 0,
            }
    })
}

// An English docstring or imperative can start with a bare verb, as in
// "Tests a configuration" or "Test whether the queue is empty." Without a
// noun phrase there is insufficient evidence to replace normal navigation.
fn starts_with_ambiguous_test_predicate(prose: &str) -> bool {
    let first = prose.trim_start().to_ascii_lowercase();
    if first.is_empty() {
        return false;
    }
    let (len, _) = intent::token(&first);
    matches!(&first[..len], "test" | "tests")
}

#[cfg(test)]
mod tests {
    use super::starts_with_ambiguous_test_predicate;
    use crate::CodeIndex;

    #[test]
    fn behavior_matches_require_related_query_terms() {
        let groups = |s: &str| super::behavior_groups(super::query_terms(&super::terms(s)));
        assert_ne!(groups("earlier results") & groups("test_out_of_order"), 0);
        assert_ne!(groups("discard invalid items") & groups("testFilter"), 0);
        assert_eq!(groups("event recorder") & groups("test_out_of_order"), 0);
        assert_eq!(groups("preorder") & groups("test_after"), 0);
    }

    #[test]
    fn bare_test_predicates_do_not_choose_test_only_retrieval() {
        assert!(starts_with_ambiguous_test_predicate(
            "Test whether the queue is empty."
        ));
        assert!(starts_with_ambiguous_test_predicate(
            " Tests a configuration."
        ));
        assert!(!starts_with_ambiguous_test_predicate(
            "Find tests for empty queues."
        ));
        assert!(!starts_with_ambiguous_test_predicate(
            "Which test covers invalid configuration?"
        ));
        assert!(!starts_with_ambiguous_test_predicate("测试配置示例"));
    }

    #[test]
    fn resolved_test_calls_supply_candidates_when_behavior_names_rank_later() -> anyhow::Result<()>
    {
        use std::{fs, process::Command};

        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(
            root.join("transform.py"),
            "def normalize(values):\n    return [value.strip() for value in values]\n",
        )?;
        fs::write(
            root.join("test_transform.py"),
            "from transform import normalize\n\ndef test_keeps_trimmed_values():\n    assert normalize([' a ']) == ['a']\n",
        )?;
        for args in [["init", "-q"], ["add", "."]] {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().expect("project path"));
        index.refresh()?;
        let matches = index.test_passages(
            "Which test exercises normalize for values with surrounding whitespace?",
            8,
        )?;
        assert_eq!(
            matches.first().map(|m| m.path.as_str()),
            Some("test_transform.py")
        );
        assert!(
            matches
                .windows(2)
                .all(|pair| pair[0].declaration != pair[1].declaration)
        );
        Ok(())
    }

    #[test]
    fn graph_fallback_honors_language_exclusions_and_anchored_questions() -> anyhow::Result<()> {
        use std::{fs, process::Command};

        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(
            root.join("transform.py"),
            "def normalize(values):\n    return [value.strip() for value in values]\n",
        )?;
        fs::write(
            root.join("test_transform.py"),
            "from transform import normalize\n\ndef test_keeps_trimmed_values():\n    assert normalize([' a ']) == ['a']\n",
        )?;
        fs::create_dir_all(root.join("tests"))?;
        fs::write(
            root.join("tests/transform.rs"),
            "fn normalize(values: Vec<&str>) -> Vec<&str> { values }\n#[test]\nfn keeps_trimmed_values() { assert_eq!(normalize(vec![\" a \"]), vec![\" a \"]); }\n",
        )?;
        for args in [["init", "-q"], ["add", "."]] {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().expect("project path"));
        index.refresh()?;
        let excluded = index.test_passages("Which tests exercise normalize without Python?", 8)?;
        assert!(
            excluded.iter().all(|m| !m.path.ends_with(".py")),
            "{excluded:?}"
        );
        let anchored = index.test_passages(
            "In the journal test where does normalize trim surrounding whitespace?",
            8,
        )?;
        assert!(
            anchored.iter().any(|m| m.path == "test_transform.py"),
            "{anchored:?}"
        );
        Ok(())
    }

    #[test]
    fn indexed_symbol_in_test_body_breaks_generic_passage_ties() -> anyhow::Result<()> {
        use std::{fs, process::Command};

        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        fs::write(
            root.join("transform.py"),
            "def normalize(values):\n    return values\n",
        )?;
        fs::write(
            root.join("test_transform.py"),
            "from transform import normalize\n\ndef test_before():\n    assert 'before'\n\ndef test_normalize_values():\n    assert normalize(['value']) == ['value']\n",
        )?;
        for args in [["init", "-q"], ["add", "."]] {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().expect("project path"));
        index.refresh()?;
        let matches =
            index.test_passages("Find the test for the before case that calls normalize.", 8)?;
        assert_eq!(matches.first().map(|m| m.declaration.0), Some(6));
        Ok(())
    }
}
