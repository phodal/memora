//! File-level reciprocal rank fusion. Each file votes once in each branch.
//! Keep the initial winner and preserve original symbol order for other slots.
use super::{CodeIndex, Hit, Results, Verified, verify, visible};
use anyhow::{Result, ensure};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

fn files<'a>(original: &'a [Hit], translated: &'a [Hit]) -> Vec<&'a str> {
    let mut scores = HashMap::<&str, f64>::new();
    let mut paths = Vec::new();
    for (list, weight) in [(original, 1.), (translated, 0.75)] {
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
            *score += weight / (5. + seen.len() as f64);
        }
    }
    // A late reply cannot move the result the user has already opened.
    let pinned = usize::from(!original.is_empty());
    paths[pinned..].sort_by(|a, b| scores[b].total_cmp(&scores[a]));
    paths
}

impl CodeIndex<'_> {
    pub(super) fn validate_branch(&self, branch: &Results, verified: &mut Verified) -> Result<()> {
        ensure!(
            !branch.literal_only && branch.project == self.project,
            "index unavailable"
        );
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
    /// The English query reuses the same selective BM25 ranking as the first
    /// pass, so a high-frequency second query does not rescore every match.
    pub fn expand_bilingual(&self, first: Results, text: &str, limit: usize) -> Result<Results> {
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
            Some(&first),
            #[cfg(feature = "local-model")]
            None,
        )?;
        timer.lap("query.expand.lexical", english.hits.len());
        ensure!(!english.literal_only, "index unavailable");
        let fused = fuse(first, english, limit);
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
        let fused = fuse(original, translated, limit);
        timer.lap("query.expand.fuse", fused.hits.len());
        Ok(fused)
    }
}

fn fuse(mut original: Results, translated: Results, limit: usize) -> Results {
    original.checked.extend(
        translated
            .checked
            .into_iter()
            .filter(|(_, hash)| hash.is_some()),
    );
    let paths = files(&original.hits, &translated.hits)
        .into_iter()
        .take(5)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut pool = original.hits;
    pool.extend(translated.hits);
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
