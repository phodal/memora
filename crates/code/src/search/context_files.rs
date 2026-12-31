//! Project-local function retrieval for compact source excerpts. Compare
//! BM25 scores within each query, never raw scores across vocabularies.
use super::{
    CodeIndex, Hit, Location, Query, Results, Verified, digest, literal, location, query_terms,
    read, terms, verify, visible,
};
use crate::postings::Lookup;
use anyhow::Result;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

const SHALLOW_SYMBOLS: usize = 12;
const CANDIDATE_SYMBOLS: usize = 48;

// Matching a phrase and its joined spelling covers both tokenized names
// and unsplit compounds. Don't manufacture phrase pairs across synonyms.
fn queries(task: &str, prompt: &str) -> Vec<String> {
    let (repeated, groups) = crate::dictionary::ordered_terms(task, task != prompt);
    let mut ordered: Vec<_> = groups.iter().flatten().cloned().collect();
    for pair in groups.windows(2) {
        for left in &pair[0] {
            for right in &pair[1] {
                ordered.push(format!("{left} {right}"));
                ordered.push(format!("{left}{right}"));
            }
        }
    }
    // Keep original script in the full view. A mixed-language request also
    // has literal Latin clues such as type and method names.
    let tokens = |text: &str| {
        query_terms(&terms(text))
            .filter(|w| w.chars().nth(1).is_some())
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let native = tokens(task);
    let literal = native
        .iter()
        .filter(|word| word.is_ascii())
        .cloned()
        .collect();
    let mut all = tokens(prompt);
    all.sort_unstable();
    all.dedup();
    let compounds: Vec<_> = task
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|word| word.contains('-') && word.split('-').all(|part| !part.is_empty()))
        .map(|word| word.replace('-', "").to_ascii_lowercase())
        .collect();
    let mut seen = HashSet::new();
    [all, repeated, ordered, literal, native]
        .into_iter()
        .filter_map(|mut words| {
            // Bound generated MATCH expressions, never interpolate user syntax.
            // A large expansion can still fall back to the normal search page.
            words.extend(compounds.iter().cloned());
            words.sort_unstable();
            if words.is_empty() || !seen.insert(words.clone()) {
                return None;
            }
            let expr = words
                .into_iter()
                .map(|word| format!("\"{word}\""))
                .collect::<Vec<_>>()
                .join(" OR ");
            (expr.len() <= 4 * 4096).then_some(expr)
        })
        .collect()
}

fn unique_files(hits: &[Hit]) -> Vec<String> {
    let mut files = Vec::new();
    for hit in hits {
        if !files.iter().any(|path| path == &hit.location.path) {
            files.push(hit.location.path.clone());
        }
    }
    files
}

fn term_coverage(text: &str, prompt: &str) -> usize {
    let normalized = terms(text);
    query_terms(&terms(prompt))
        .filter(|term| {
            normalized.split_whitespace().any(|word| word == *term)
                || text.to_ascii_lowercase().contains(term)
        })
        .count()
}

fn hit_evidence(
    root: &Path,
    hit: &Hit,
    checked: &HashMap<String, Option<String>>,
) -> Result<String> {
    let mut text = format!("{} {}", hit.location.path, hit.location.name);
    if !hit.snippet.is_empty() {
        text.push(' ');
        text.push_str(&hit.snippet);
        return Ok(text);
    }
    let Some(Some(expected)) = checked.get(&hit.location.path) else {
        return Ok(text);
    };
    let Some(src) = read(root, &hit.location.path)? else {
        return Ok(text);
    };
    if digest(&src) != *expected {
        return Ok(text);
    }
    let lines: Vec<_> = src.lines().collect();
    let start = hit.location.start.saturating_sub(1);
    let end = hit.location.end.min(lines.len());
    if start < end {
        text.push(' ');
        text.push_str(&lines[start..end].join("\n"));
    }
    Ok(text)
}

fn file_slot(hits: &[Hit], file_index: usize) -> usize {
    let mut seen = Vec::new();
    for (i, hit) in hits.iter().enumerate() {
        if seen.iter().any(|path| path == &hit.location.path) {
            continue;
        }
        if seen.len() == file_index {
            return i;
        }
        seen.push(hit.location.path.clone());
    }
    hits.len()
}

struct Candidate {
    loc: Location,
    score: f64,
    best: f64,
    symbols: HashMap<(usize, usize), f64>,
}

impl CodeIndex<'_> {
    fn function_candidates(
        &self,
        query: &Query<'_>,
        prompt: &str,
        result: &mut Results,
    ) -> Result<()> {
        let join = match self.document_lookup()? {
            Lookup::Single | Lookup::Local => "s.id=+p.rowid",
            Lookup::Scoped => "s.project=?1 AND coalesce(s.fts,s.id)=+p.rowid",
            Lookup::Mapped => "coalesce(s.fts,s.id)=+p.rowid",
        };
        let sql = format!(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,p.rank
            FROM code_terms p CROSS JOIN code_symbol s ON {join}
            CROSS JOIN code_file f ON f.id=s.file
            WHERE f.project=?1 AND code_terms MATCH ?2 AND s.kind='function' AND s.is_test=0
            ORDER BY p.rank LIMIT ?3"
        );
        let mut stmt = self.db.prepare_cached(&sql)?;
        let mut verified = Verified::new(visible(self.project)?);
        let mut files = HashMap::<String, Candidate>::new();
        let root = Path::new(self.project);
        for expr in queries(query.retrieval.trim(), prompt) {
            let mut rows = stmt.query(rusqlite::params![
                self.project,
                expr,
                crate::postings::DEFINITION_LIMIT as i64
            ])?;
            let mut seen = HashSet::new();
            let mut peak = None;
            while let Some(row) = rows.next()? {
                let loc = location(row)?;
                let path = &loc.path;
                let strength = -row.get::<_, f64>(6)?;
                if !strength.is_finite()
                    || strength <= 0.
                    || query.excludes(path)
                    || query.excluded_name(&loc.name)
                    || query.source.deprioritize(path)
                    || crate::navigation::test_file(path)
                    || memora_storage::sensitive(path)
                    || memora_storage::sensitive(&loc.name)
                {
                    continue;
                }
                let hash: String = row.get(5)?;
                if !verify(&mut verified, root, path, hash.clone())?
                    || result
                        .checked
                        .get(path)
                        .is_some_and(|h| h.as_ref() != Some(&hash))
                {
                    continue;
                }
                // Each file contributes just its strongest function per view.
                let score = strength / *peak.get_or_insert(strength);
                let entry = files.entry(path.clone()).or_insert_with(|| Candidate {
                    loc: loc.clone(),
                    score: 0.,
                    best: 0.,
                    symbols: HashMap::new(),
                });
                if seen.insert(path.clone()) {
                    entry.score += score;
                    entry.best = entry.best.max(score);
                }
                let current = entry
                    .symbols
                    .get(&(entry.loc.start, entry.loc.end))
                    .copied()
                    .unwrap_or_default();
                let support = entry.symbols.entry((loc.start, loc.end)).or_default();
                *support += score;
                if *support > current {
                    entry.loc = loc;
                }
            }
        }
        let mut ranked: Vec<_> = files.into_values().collect();
        ranked.sort_by(|a, b| {
            // Balance the strongest individual reading with agreement
            // across readings. Neither branch order nor rank pins a file.
            (b.score + b.best)
                .total_cmp(&(a.score + a.best))
                .then(a.loc.path.cmp(&b.loc.path))
        });
        // Keep direct matches for quoted or qualified literals, including
        // ones outside function definitions. The search page already applied
        // query exclusions. Only verified snippets may supply this evidence.
        let clues = super::recall::Clues::new(query.retrieval.trim(), false)?;
        let mut exact = Vec::new();
        let mut fallback = Vec::new();
        for hit in std::mem::take(&mut result.hits) {
            let path = &hit.location.path;
            let matched = clues.support(&hit.snippet);
            if matched != 0
                && result.checked.get(path).is_some_and(Option::is_some)
                && !query.source.deprioritize(path)
                && !crate::navigation::test_file(path)
            {
                exact.push((matched, hit));
            } else {
                fallback.push(hit);
            }
        }
        exact.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
        let mut leaders: Vec<_> = exact.into_iter().map(|(_, h)| h).collect();
        // collect_context rechecks the digest and admissibility before reading
        // full lines. Do not overwrite the first snapshot or revive stale hits.
        for candidate in ranked.into_iter().take(CANDIDATE_SYMBOLS) {
            let loc = candidate.loc;
            if let Some(Some(hash)) = verified.checked.remove(&loc.path) {
                result.checked.entry(loc.path.clone()).or_insert(Some(hash));
                leaders.push(literal::location_hit(loc, String::new()));
            }
        }
        leaders.append(&mut fallback);
        let mut emitted = HashSet::new();
        leaders.retain(|hit| {
            let loc = &hit.location;
            emitted.insert((loc.path.clone(), loc.name.clone(), loc.start))
        });
        result.stale.extend(
            verified
                .checked
                .into_iter()
                .filter_map(|(path, hash)| hash.is_none().then_some(path)),
        );
        // The new representatives can include competing cfg definitions.
        query.resolve(&mut leaders, root, &result.checked)?;
        result.hits = leaders;
        Ok(())
    }

    fn merge_definition_fallback(
        &self,
        result: &mut Results,
        expanded: &[Hit],
        prompt: &str,
    ) -> Result<()> {
        let top = super::context::TARGET_FILES;
        let expanded_top = unique_files(expanded);
        let root = Path::new(self.project);
        let mut promoted = false;
        for hit in expanded
            .iter()
            .filter(|hit| hit.location.kind != "function")
        {
            let path = hit.location.path.clone();
            let files = unique_files(&result.hits);
            if files.iter().take(top).any(|seen| seen == &path) {
                continue;
            }
            let last_coverage = match files.get(top - 1).and_then(|last| {
                result
                    .hits
                    .iter()
                    .find(|existing| existing.location.path == *last)
            }) {
                Some(existing) => Some(term_coverage(
                    &hit_evidence(root, existing, &result.checked)?,
                    prompt,
                )),
                None => None,
            };
            let hit_coverage = term_coverage(&hit_evidence(root, hit, &result.checked)?, prompt);
            let replace_last = !promoted
                && files.len() >= top
                && expanded_top.iter().take(top).any(|seen| seen == &path)
                && last_coverage.is_some_and(|cover| hit_coverage > cover);
            if replace_last {
                // Keep the promoted definition as the file's primary hit.
                // A lower-ranked function on the same path would otherwise
                // win collect_context's first-excerpt rule.
                result
                    .hits
                    .retain(|existing| existing.location.path != path);
                let at = file_slot(&result.hits, top - 1);
                result.hits.insert(at, hit.clone());
                promoted = true;
            } else if !files.iter().any(|seen| seen == &path) {
                result.hits.push(hit.clone());
            }
        }
        Ok(())
    }

    pub(super) fn compact_candidates(
        &self,
        raw: &str,
    ) -> Result<(Results, String, Option<Vec<super::Hit>>)> {
        anyhow::ensure!(raw.trim().len() <= 4096, "query exceeds 4096 bytes");
        let parsed = Query::parse(raw.trim());
        let task = parsed.retrieval.trim();
        let prose = parsed.source.files.is_empty()
            && parsed.rejected.is_empty()
            && (task.chars().any(super::han)
                || (!literal::identifier(task) && query_terms(&terms(task)).take(3).count() >= 3));
        if !prose {
            return Ok((
                self.search(raw, SHALLOW_SYMBOLS, true, &[])?,
                raw.to_owned(),
                None,
            ));
        }
        let result = self.search(raw, CANDIDATE_SYMBOLS, true, &[])?;
        let direct = parsed.intent.implementation_only_or_general()
            && parsed.language.is_none()
            && !result
                .hits
                .first()
                .is_some_and(|h| parsed.requested.contains(&h.location.name));
        if !direct
            || result.semantic
            || result.literal_only
            || std::env::var("MEMORA_CODE_RERANK").as_deref() == Ok("1")
        {
            let (mut result, prompt) =
                self.expand_evidence(raw, result, CANDIDATE_SYMBOLS, true)?;
            if result.literal_only || result.semantic {
                result.hits.truncate(SHALLOW_SYMBOLS);
            }
            return Ok((result, prompt, None));
        }
        // Keep translated types, constants and other non-function definitions
        // available when function votes do not fill the requested page.
        let (mut result, prompt) = self.expand_evidence(raw, result, CANDIDATE_SYMBOLS, false)?;
        let symbols = result.hits.clone();
        self.function_candidates(&parsed, &prompt, &mut result)?;
        // Weak function votes must not push a stronger translated type,
        // enum or constant out of the four-file context page.
        if prompt != task {
            self.merge_definition_fallback(&mut result, &symbols, &prompt)?;
        }
        Ok((result, prompt, Some(symbols)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrases_follow_source_order_and_never_interpret_query_syntax() {
        let q = "openCache \" OR (archive-file*)";
        let views = queries(q, q);
        assert!(views.iter().any(|v| v.contains("\"open cache\"")));
        assert!(views.iter().any(|v| v.contains("\"archivefile\"")));
        assert!(
            views
                .iter()
                .all(|v| !v.contains("cache open") && !v.contains(['(', '*']))
        );
        assert_eq!(views.iter().collect::<HashSet<_>>().len(), views.len());
    }

    #[test]
    fn no_dictionary_expansion_when_the_original_prompt_is_unchanged() {
        let task = "缓存文件";
        assert!(queries(task, task).iter().all(|q| !q.contains("cache")));
        assert!(
            queries(task, "缓存文件 cache file")
                .iter()
                .any(|q| q.contains("cache"))
        );
    }
}
