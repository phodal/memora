//! File-level reciprocal rank fusion. Each file votes once in each branch.
//! Pin the displayed winner for late replies and explicit targets for tasks.
use super::{CodeIndex, Hit, Results, Verified, rerank::FieldVotes, verify, visible};
use anyhow::{Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Clone, Copy)]
pub(super) struct Branch<'a> {
    pub original: &'a Results,
    pub fields: Option<&'a FieldVotes>,
}

fn files<'a>(original: &'a [Hit], translated: &'a [Hit], pin: bool) -> Vec<&'a str> {
    let mut scores = HashMap::<&str, f64>::new();
    let mut paths = Vec::new();
    // Scale RRF smoothing to the observed file depth. Duplicate
    // definitions in either branch cannot inflate its vote.
    let depth = original
        .iter()
        .map(|h| &h.location.path)
        .collect::<HashSet<_>>()
        .len();
    for list in [original, translated] {
        let mut seen = HashSet::new();
        for hit in list {
            let path = hit.location.path.as_str();
            if !seen.insert(path) {
                continue;
            }
            let score = scores.entry(path).or_insert_with(|| {
                paths.push(path);
                0.
            });
            *score += 1. / (depth + seen.len()) as f64;
        }
    }
    // A late reply cannot move the result the user has already opened.
    let pinned = usize::from(pin && !original.is_empty());
    paths[pinned..].sort_by(|a, b| scores[b].total_cmp(&scores[a]));
    paths
}

impl CodeIndex<'_> {
    pub(super) fn validate_branch(&self, branch: &Results, verified: &mut Verified) -> Result<()> {
        ensure!(
            !branch.literal_only && branch.project == self.project,
            "index unavailable"
        );
        // Validate a whole expansion against this request's Git visibility in
        // one batch. The per-file digest checks below still run independently.
        verified.allowed.prime(
            branch
                .checked
                .iter()
                .filter_map(|(path, hash)| hash.as_ref().map(|_| path.as_str())),
        )?;
        for (path, hash) in &branch.checked {
            if let Some(hash) = hash {
                ensure!(
                    verify(verified, Path::new(self.project), path, hash.clone())?,
                    "source changed during expansion"
                );
            }
        }
        Ok(())
    }

    /// Expand only the lexical branch. Both branches share a single current
    /// file verification pass, never the allowlist from the previous request.
    /// Use the same single-pass BM25 ranking as the original query.
    pub fn expand_bilingual(&self, first: Results, text: &str, limit: usize) -> Result<Results> {
        self.expand_branch(first, text, limit, None, None)
    }

    fn expand_branch(
        &self,
        first: Results,
        text: &str,
        limit: usize,
        task: Option<&super::Query<'_>>,
        fields: Option<&FieldVotes>,
    ) -> Result<Results> {
        let text = text.trim();
        ensure!(
            !text.is_empty() && text.len() <= 4096 && (1..=50).contains(&limit),
            "invalid expansion"
        );
        let mut timer = crate::IndexTimer::start();
        let english = self.search_inner(
            text,
            limit.max(12),
            false,
            &[],
            Some(Branch {
                original: &first,
                fields,
            }),
            #[cfg(feature = "local-model")]
            None,
        )?;
        timer.lap("query.expand.search", english.hits.len());
        ensure!(!english.literal_only, "index unavailable");
        let fused = fuse(first, english, limit, task);
        timer.lap("query.expand.fuse", fused.hits.len());
        Ok(fused)
    }

    pub fn bilingual(
        &self,
        original: Results,
        translated: Results,
        limit: usize,
    ) -> Result<Results> {
        let mut timer = crate::IndexTimer::start();
        let mut verified = Verified::new(visible(self.project)?);
        self.validate_branch(&original, &mut verified)?;
        self.validate_branch(&translated, &mut verified)?;
        for (path, hash) in &translated.checked {
            if let Some(previous) = original.checked.get(path) {
                ensure!(previous == hash, "source changed during expansion");
            }
        }
        timer.lap("query.expand.verify", verified.checked.len());
        let fused = fuse(original, translated, limit, None);
        timer.lap("query.expand.fuse", fused.hits.len());
        Ok(fused)
    }
}

fn fuse(
    mut original: Results,
    mut translated: Results,
    limit: usize,
    task: Option<&super::Query<'_>>,
) -> Results {
    original.checked.extend(
        translated
            .checked
            .into_iter()
            .filter(|(_, hash)| hash.is_some()),
    );
    // The translated prompt no longer carries the original exclusions.
    // Remove ineligible files before they vote or occupy a page slot.
    if let Some(query) = task {
        translated.hits.retain(|h| {
            let path = &h.location.path;
            !query.excludes(path)
                && !query.excluded_name(&h.location.name)
                && !(super::source::test_path(path) && query.source.excluded_test_path(path))
        });
    }
    let pin = task.is_none_or(|query| {
        original.hits.first().is_some_and(|hit| {
            query.source.files.contains_key(&hit.location.path)
                || hit.location.name == query.retrieval
                || hit.identifier.as_ref().is_some_and(|name| {
                    query
                        .retrieval
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|word| word == name)
                })
        })
    });
    let paths = files(&original.hits, &translated.hits, pin)
        .into_iter()
        .take(limit)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut pool = original.hits;
    if task.is_some() {
        // Alternate branches so the file shortlist cannot starve translated
        // symbols when the original query already filled every slot.
        let mut a = pool.into_iter();
        let mut b = translated.hits.into_iter();
        pool = (0..limit)
            .flat_map(|_| [a.next(), b.next()])
            .flatten()
            .collect();
        original.semantic |= translated.semantic;
        original.offline |= translated.offline;
    } else {
        pool.extend(translated.hits);
    }
    let mut hits = Vec::new();
    for path in paths {
        if let Some(pos) = pool.iter().position(|h| h.location.path == path) {
            hits.push(pool.remove(pos))
        }
    }
    hits.extend(pool);
    let mut seen = HashSet::new();
    hits.retain(|hit| {
        seen.insert((
            hit.location.path.clone(),
            hit.location.name.clone(),
            hit.location.start,
        ))
    });
    hits.truncate(limit);
    original.hits = hits;
    original.stale.extend(translated.stale);
    original.stale.sort();
    original.stale.dedup();
    original
}

impl CodeIndex<'_> {
    /// Use the normal multilingual search first. A separate lexical branch
    /// preserves mixed-language identifiers without embedding dictionary glosses.
    pub fn search_bilingual(&self, q: &str, limit: usize, semantic: bool) -> Result<Results> {
        self.evidence_search(q, limit, semantic)
            .map(|(result, _)| result)
    }

    pub(crate) fn evidence_search(
        &self,
        q: &str,
        limit: usize,
        semantic: bool,
    ) -> Result<(Results, String)> {
        let q = q.trim();
        let result = self.search(q, limit, semantic, &[])?;
        self.expand_evidence(q, result, limit, semantic)
    }

    /// Task planning can reject the original hits before any lexical expansion.
    pub(crate) fn expand_evidence(
        &self,
        q: &str,
        mut result: Results,
        limit: usize,
        allow_rerank: bool,
    ) -> Result<(Results, String)> {
        #[cfg(not(feature = "local-model"))]
        let _ = allow_rerank;
        if result.literal_only || memora_storage::sensitive(q) {
            return Ok((result, q.to_owned()));
        }
        let query = super::Query::parse(q);
        let q = query.retrieval.trim();
        let translation = crate::dictionary::translate(q, result.semantic && !result.offline);
        if let (Some(focused), Some(full)) = (&translation.focused, &translation.branch) {
            // Both lexical expansions must consume the precomputed symbol IDs
            // on the same read snapshot. Retain their independent Git checks,
            // normalization and fusion order. Never cache votes across calls.
            let _snapshot = self
                .db
                .is_autocommit()
                .then(|| self.db.unchecked_transaction())
                .transpose()?;
            let branches = [focused.as_str(), full.as_str()];
            let queries =
                branches.map(|text| super::query(super::Query::parse(text).retrieval.trim()));
            let votes = self.field_votes(queries.each_ref().map(String::as_str))?;
            for (text, fields) in branches.into_iter().zip(&votes) {
                result = self.expand_branch(result, text, limit, Some(&query), Some(fields))?;
            }
        } else if let Some(text) = &translation.branch {
            result = self.expand_branch(result, text, limit, Some(&query), None)?;
        }
        #[cfg(feature = "local-model")]
        if allow_rerank
            && std::env::var("MEMORA_CODE_RERANK").as_deref() == Ok("1")
            && let Ok(settings) = memora_model::Settings::read(self.db)
        {
            let model = memora_model::LlamaRerank::new(memora_model::client(5), settings.rerank);
            rerank(q, &mut result.hits, &model);
        }
        // Reranking can also change a monolingual result.
        query.resolve(&mut result.hits, Path::new(self.project), &result.checked)?;
        Ok((result, translation.prompt(q)))
    }
}

#[cfg(feature = "local-model")]
fn rerank(q: &str, hits: &mut [Hit], model: &dyn memora_model::Rerank) {
    let n = hits.len().min(8);
    if n < 2 || q.len() > 1024 || hits[0].location.name == q || memora_storage::sensitive(q) {
        return;
    }
    let docs = hits[..n]
        .iter()
        .map(|h| {
            format!(
                "{} {}\n{}",
                h.location.path,
                h.location.name,
                h.snippet.chars().take(768).collect::<String>()
            )
        })
        .collect::<Vec<_>>();
    if docs.iter().any(|d| memora_storage::sensitive(d)) {
        return;
    }
    let Ok(scores) = model.rerank(q, &docs) else {
        return;
    };
    if scores.len() != n || scores.iter().any(|s| !s.is_finite()) {
        return;
    }
    let mut order = (0..n).collect::<Vec<_>>();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    let ranked = order
        .into_iter()
        .map(|i| hits[i].clone())
        .collect::<Vec<_>>();
    hits[..n].clone_from_slice(&ranked);
}

#[cfg(all(test, feature = "local-model"))]
mod tests {
    use super::super::literal::line_hit;
    use super::*;

    struct Fake(Vec<f32>);
    impl memora_model::Rerank for Fake {
        fn rerank(&self, _: &str, _: &[String]) -> Result<Vec<f32>> {
            ensure!(!self.0.is_empty(), "offline");
            Ok(self.0.clone())
        }
    }

    #[test]
    fn reranking_is_stable_bounded_and_fails_closed_to_retrieval_order() {
        let mut hits = (1..=9)
            .map(|n| line_hit("lib.rs", "key", n, "text".into()))
            .collect::<Vec<_>>();
        for bad in [vec![], vec![0.], vec![f32::NAN; 8], vec![1.; 8]] {
            rerank("which implementation", &mut hits, &Fake(bad));
            assert_eq!(hits[0].location.start, 1);
        }
        rerank(
            "which implementation",
            &mut hits,
            &Fake((1..=8).map(|i| i as f32).collect()),
        );
        assert_eq!(hits[0].location.start, 8);
        assert_eq!(hits[8].location.start, 9);
    }
}

#[test]
fn excluded_translation_cannot_consume_a_file_slot() -> Result<()> {
    use super::literal;
    let root = tempfile::tempdir()?;
    let branch = |paths: &[&str]| -> Result<Results> {
        let mut result = literal::search(root.path(), &["unused.rs".into()], "test", 4)?;
        result.hits = paths
            .iter()
            .map(|p| literal::line_hit(p, "test", 1, "text".into()))
            .collect();
        Ok(result)
    };
    let paths = ["a.rs", "b.rs", "c.rs", "d.rs"];
    for text in [
        "Find cacheSize without Python",
        "查看 cacheSize，不要 Python",
    ] {
        let query = super::Query::parse(text);
        let page = fuse(
            branch(&paths)?,
            branch(&["cache.py"])?,
            paths.len(),
            Some(&query),
        );
        assert_eq!(
            page.hits
                .iter()
                .map(|h| h.location.path.as_str())
                .collect::<Vec<_>>(),
            paths
        );
    }
    Ok(())
}

#[test]
fn late_replies_keep_the_open_file_while_tasks_can_follow_agreement() {
    use super::literal::line_hit;
    let hit = |p| line_hit(p, "sample", 1, "text".into());
    let a = [hit("one.rs"), hit("both.rs")];
    let b = [hit("both.rs"), hit("both.rs"), hit("other.rs")];
    assert_eq!(files(&a, &b, true)[0], "one.rs");
    assert_eq!(files(&a, &b, false), ["both.rs", "one.rs", "other.rs"]);
    assert_eq!(files(&a, &b[2..], false)[0], "one.rs");
}

#[test]
fn translation_cannot_reintroduce_an_excluded_test_role() -> Result<()> {
    use super::literal;
    let root = tempfile::tempdir()?;
    let branch = |paths: &[&str]| -> Result<Results> {
        let mut result = literal::search(root.path(), &["unused.rs".into()], "test", 4)?;
        result.hits = paths
            .iter()
            .map(|p| literal::line_hit(p, "test", 1, "text".into()))
            .collect();
        Ok(result)
    };
    for q in [
        "Find unit tests but not integration tests",
        "看单元测试，不看集成测试",
    ] {
        let query = super::Query::parse(q);
        let excluded = "tests/integration.py";
        let wanted = "tests/unit.py";
        let page = fuse(
            branch(&[wanted])?,
            branch(&[excluded, wanted])?,
            2,
            Some(&query),
        );
        assert_eq!(page.hits.len(), 1, "{q}");
        assert_eq!(page.hits[0].location.path, wanted, "{q}");
    }
    Ok(())
}
