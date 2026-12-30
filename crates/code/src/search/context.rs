//! Compact, project-bound edit evidence. Preserve search order and source coordinates.
use super::{CodeIndex, digest, read};
use anyhow::Result;
use memora_storage::sensitive;
use rusqlite::params;
use serde::Serialize;
use std::{collections::HashSet, path::Path};

pub(super) const TARGET_FILES: usize = 4;
const DEFAULT_SOURCE_BYTES: usize = 8192;
const MAX_SOURCE_BYTES: usize = 24576;
const MAX_EXCERPT_BYTES: usize = 3072;

#[derive(Serialize, Debug)]
pub struct CodeContext {
    pub targets: Vec<ContextExcerpt>,
    pub related_definitions: Vec<ContextExcerpt>,
    pub relevant_tests: Vec<ContextExcerpt>,
    pub truncated: bool,
    pub literal_only: bool,
    pub semantic: bool,
    pub offline: bool,
    pub stale: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct ContextExcerpt {
    pub rank: usize,
    pub path: String,
    pub name: String,
    pub start: usize,
    pub end: usize,
    pub snippet: String,
    /// Gaps within this symbol, not a claim about other excerpts or files.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub omitted_ranges: Vec<[usize; 2]>,
}

/// One-based inclusive lines of the enclosing symbol absent from this excerpt.
/// A contiguous opening and a later match can leave a gap on either side.
fn gaps(start: usize, end: usize, opening: usize, first: usize, last: usize) -> Vec<[usize; 2]> {
    let mut gaps = Vec::new();
    if start == 0 || start > end || first == 0 || first > last || last < start || first > end {
        return gaps;
    }
    let next = start.saturating_add(opening);
    if next < first {
        gaps.push([next, first - 1]);
    }
    if last < end && next <= end {
        gaps.push([next.max(last + 1), end]);
    }
    gaps
}

impl super::Hit {
    /// Ranges to inspect locally before reasoning across an excerpt boundary.
    pub fn omitted_ranges(&self) -> Vec<[usize; 2]> {
        gaps(
            self.location.start,
            self.location.end,
            self.opening_lines.len(),
            self.snippet_start,
            self.snippet_end,
        )
    }
}

impl CodeIndex<'_> {
    /// Return a small evidence set, without exposing the ranking graph or history.
    pub fn context(&self, query: &str) -> Result<CodeContext> {
        self.collect_context(query, DEFAULT_SOURCE_BYTES, false)
    }

    /// Opt into secondary evidence windows and an explicit total source budget.
    pub fn context_with_budget(&self, query: &str, source_bytes: usize) -> Result<CodeContext> {
        anyhow::ensure!(
            (1024..=MAX_SOURCE_BYTES).contains(&source_bytes),
            "source_bytes must be between 1024 and 24576"
        );
        self.collect_context(query, source_bytes, true)
    }

    fn collect_context(
        &self,
        query: &str,
        source_bytes: usize,
        expand: bool,
    ) -> Result<CodeContext> {
        anyhow::ensure!(!sensitive(query), "sensitive query");
        let (mut results, prompt, ranked_files) = self.compact_candidates(query)?;
        results.prefer_source(query);
        let mut out = CodeContext {
            targets: vec![],
            related_definitions: vec![],
            relevant_tests: vec![],
            truncated: false,
            literal_only: results.literal_only,
            semantic: results.semantic,
            offline: results.offline,
            stale: results.stale,
        };
        let names: HashSet<_> = query
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|s| s.len() >= 3)
            .collect();
        // A weak lexical hit in a test file alone is not evidence for a named target.
        let identifiers: HashSet<_> = results
            .hits
            .iter()
            .flat_map(|hit| hit.location.name.split("::"))
            .filter(|name| names.contains(name))
            .map(str::to_owned)
            .collect();
        let matches_test = |text: &str| {
            identifiers.is_empty()
                || text
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|word| identifiers.contains(word))
        };
        let mut seen = HashSet::new();
        let mut remaining = source_bytes;
        let normalized = super::terms(&prompt);
        let mut terms = HashSet::new();
        for word in super::context_files::context_terms(&normalized) {
            terms.insert(word);
            if terms.len() == 64 {
                break;
            }
        }
        let mut windows = Vec::new();
        if !results.hits.iter().any(|h| {
            crate::navigation::test_file(&h.location.path)
                && (matches_test(&h.location.name) || matches_test(&h.snippet))
        }) && let Some(test) = crate::navigation::test_excerpt(self, query)?
            && matches_test(&test.snippet)
        {
            if test.snippet.len() <= MAX_EXCERPT_BYTES.min(remaining) {
                remaining -= test.snippet.len();
                out.relevant_tests.push(test);
            } else {
                out.truncated = true;
            }
        }
        for (index, hit) in results.hits.into_iter().enumerate() {
            let loc = hit.location;
            let path = loc.path;
            let test = crate::navigation::test_file(&path);
            if (test && !matches_test(&loc.name) && !matches_test(&hit.snippet))
                || sensitive(&path)
                || !seen.insert(path.clone())
            {
                continue;
            }
            if (test && !out.relevant_tests.is_empty())
                || (!test && out.targets.len() >= TARGET_FILES)
            {
                out.truncated = true;
                continue;
            }
            // Literal and document hits have no verified index digest. Never
            // expand them beyond the excerpt returned by search.
            let source = if let Some(Some(expected)) = results.checked.get(&path) {
                let src = read(Path::new(self.project), &path)?;
                let Some(src) = src.filter(|s| digest(s) == *expected) else {
                    out.stale.push(path);
                    continue;
                };
                if !crate::navigation::admissible(&path, &src) {
                    out.truncated = true;
                    continue;
                }
                Some(src)
            } else {
                None
            };
            let mut item = ContextExcerpt {
                rank: index + 1,
                path: path.clone(),
                name: loc.name,
                start: hit.snippet_start,
                end: hit.snippet_end,
                snippet: hit.snippet,
                omitted_ranges: Vec::new(),
            };
            let limit = if ranked_files && !test {
                MAX_EXCERPT_BYTES.min(remaining / (TARGET_FILES - out.targets.len()))
            } else {
                MAX_EXCERPT_BYTES.min(remaining)
            };
            let display_source = source.as_deref().map(crate::navigation::redact_source);
            let lines: Vec<_> = display_source
                .as_deref()
                .unwrap_or_default()
                .lines()
                .collect();
            if !results.literal_only
                && let Some(src) = source.as_deref()
            {
                if lines.len() <= 40 && src.len() <= limit {
                    item.start = 1;
                    item.end = lines.len();
                    item.snippet = display_source.as_deref().unwrap_or_default().to_owned();
                } else {
                    // Indexed fragments may omit indentation or start inside a function.
                    // Return exact lines when possible, including guards before the hit.
                    if loc.kind == "function"
                        && loc.start > 0
                        && loc.start <= item.start
                        && item.end <= loc.end
                        && loc.end <= lines.len()
                        && ((ranked_files && src.len() <= 512 * 1024)
                            || lines[loc.start - 1..loc.end]
                                .iter()
                                .map(|line| line.len() + 1)
                                .sum::<usize>()
                                <= limit + 1)
                    {
                        item.start = loc.start;
                        item.end = loc.end;
                    }
                    if item.start == 0 || item.start > item.end || item.end > lines.len() {
                        out.truncated = true;
                        continue;
                    }
                    let excerpt = &lines[item.start - 1..item.end];
                    if (expand || ranked_files)
                        && excerpt.iter().map(|l| l.len() + 1).sum::<usize>() > limit + 1
                    {
                        // Retain the strongest matching complete lines, never half a line.
                        if let Some((lo, hi, _)) = best_window(excerpt, &terms, limit) {
                            item.end = item.start + hi - 1;
                            item.start += lo;
                        } else if hit.snippet_start > 0
                            && hit.snippet_end <= lines.len()
                            && hit.snippet_start <= hit.snippet_end
                        {
                            item.start = hit.snippet_start;
                            item.end = hit.snippet_end;
                        } else {
                            out.truncated = true;
                            continue;
                        }
                        out.truncated = true;
                    }
                    item.snippet = lines[item.start - 1..item.end].join("\n");
                }
                if loc.end <= lines.len() {
                    item.omitted_ranges = gaps(loc.start, loc.end, 0, item.start, item.end);
                    out.truncated |= !item.omitted_ranges.is_empty();
                }
            }
            if item.snippet.len() > limit || sensitive(&item.snippet) {
                out.truncated = true;
                continue;
            }
            remaining -= item.snippet.len();
            if test {
                out.relevant_tests.push(item);
                continue;
            }
            let covered = item.start..=item.end;
            out.targets.push(item);
            let Some(src) = source.as_deref().filter(|_| !results.literal_only) else {
                continue;
            };
            if covered.start() == &1 && *covered.end() >= lines.len() {
                continue;
            }
            // The primary rank is file-diverse. Queue disjoint evidence only
            // from the same digest-checked, admissible, redacted snapshot.
            if (expand || ranked_files)
                && terms.len() >= 2
                && remaining >= 256
                && src.len() <= 512 * 1024
            {
                let before = *covered.start() - 1;
                let after = *covered.end();
                for (offset, region) in [(0, &lines[..before]), (after, &lines[after..])] {
                    if let Some((lo, hi, score)) = best_window(region, &terms, 1280)
                        && score.0 >= 2
                    {
                        windows.push((
                            score,
                            ContextExcerpt {
                                rank: index + 1,
                                path: path.clone(),
                                name: String::new(),
                                start: offset + lo + 1,
                                end: offset + hi,
                                snippet: region[lo..hi].join("\n"),
                                omitted_ranges: Vec::new(),
                            },
                        ));
                    }
                }
            }
            // A guard may be ranked highly while the requested concrete
            // definitions live further down in the same file.
            let mut stmt = self.db.prepare_cached(
                "SELECT s.name,s.first_line,s.last_line FROM code_symbol s
                 JOIN code_file f ON f.id=s.file WHERE f.project=? AND f.path=? AND f.digest=?
                 ORDER BY s.first_line,s.id",
            )?;
            let mut rows = stmt.query(params![self.project, path, digest(src)])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                let start = row.get::<_, u32>(1)? as usize;
                if !names.contains(name.as_str()) || covered.contains(&start) || start == 0 {
                    continue;
                }
                let last = row.get::<_, u32>(2)? as usize;
                let end = last.min(start + 11).min(lines.len());
                out.truncated |= end < last;
                if end < start {
                    continue;
                }
                let snippet = lines[start - 1..end].join("\n");
                if snippet.len() > remaining.min(1024)
                    || sensitive(&snippet)
                    || out.related_definitions.len() >= 4
                {
                    out.truncated = true;
                    continue;
                }
                remaining -= snippet.len();
                out.related_definitions.push(ContextExcerpt {
                    rank: index + 1,
                    path: path.clone(),
                    name,
                    start,
                    end,
                    snippet,
                    omitted_ranges: gaps(start, last, 0, start, end),
                });
            }
        }
        windows.sort_by_key(|(score, item)| (std::cmp::Reverse(*score), item.rank));
        for (_, mut item) in windows {
            if out
                .related_definitions
                .iter()
                .any(|d| d.path == item.path && d.start <= item.end && item.start <= d.end)
            {
                continue;
            }
            if ranked_files && item.snippet.len() > remaining && remaining >= 256 {
                let region: Vec<_> = item.snippet.split('\n').collect();
                if let Some((lo, hi, score)) = best_window(&region, &terms, remaining)
                    && score.0 >= 2
                {
                    item.end = item.start + hi - 1;
                    item.start += lo;
                    item.snippet = region[lo..hi].join("\n");
                    out.truncated = true;
                }
            }
            if item.snippet.len() > remaining || sensitive(&item.snippet) {
                out.truncated = true;
                continue;
            }
            remaining -= item.snippet.len();
            out.targets.push(item);
        }
        Ok(out)
    }
}

fn guard(line: &str) -> bool {
    let text = line.trim_start();
    [
        "if ", "if(", "case ", "match ", "guard ", "switch ", "elif ",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
}

// Prefer local co-occurrence to repeated mentions of one identifier.
// Ranges are zero-based and half-open until serialized as source coordinates.
fn best_window(
    lines: &[&str],
    terms: &HashSet<&str>,
    budget: usize,
) -> Option<(usize, usize, (u32, u32))> {
    if terms.is_empty() || budget == 0 {
        return None;
    }
    let mut words: Vec<_> = terms.iter().copied().collect();
    words.sort_unstable();
    let masks: Vec<u64> = lines
        .iter()
        .map(|line| {
            let mut mask = 0;
            if line.len() <= budget {
                for word in super::query_terms(&super::terms(line)) {
                    if let Ok(bit) = words.binary_search(&word) {
                        mask |= 1u64 << bit;
                    }
                }
            }
            mask
        })
        .collect();
    let mut best = None;
    let mut high = (0, 0);
    for (i, &mask) in masks.iter().enumerate() {
        if mask == 0 {
            continue;
        }
        let (mut lo, mut hi) = (i, i + 1);
        let mut left = budget - lines[i].len();
        let mut union = mask;
        // Include nearby guards, arguments and outcomes. Bound work even
        // for very short lines and do not cross an oversized line.
        for n in 1..=12 {
            if let Some(j) = i.checked_sub(n)
                && j + 1 == lo
                && lines[j].len() < left
            {
                lo = j;
                left -= lines[j].len() + 1;
                union |= masks[j];
            }
            if i + n == hi && hi < lines.len() && lines[hi].len() < left {
                left -= lines[hi].len() + 1;
                union |= masks[hi];
                hi += 1;
            }
        }
        let text = lines[i].trim_start();
        let guard = guard(text);
        let effect = text.contains(" = ") || text.contains(".push(") || text.starts_with("return ");
        let score = (
            union.count_ones() + u32::from(guard && mask.count_ones() >= 2),
            mask.count_ones() * 4 + 2 * u32::from(guard) + u32::from(effect),
        );
        if score > high {
            best = Some((lo, hi, score));
            high = score;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::gaps;

    #[test]
    fn complements_only_lines_inside_the_symbol() {
        assert_eq!(gaps(5, 30, 3, 14, 18), [[8, 13], [19, 30]]);
        assert_eq!(gaps(5, 30, 0, 6, 29), [[5, 5], [30, 30]]);
        assert_eq!(gaps(5, 30, 0, 2, 12), [[13, 30]]);
        assert_eq!(gaps(5, 30, 0, 18, 34), [[5, 17]]);
        assert!(gaps(5, 30, 3, 8, 30).is_empty());
        assert!(gaps(5, 30, 0, 1, 31).is_empty());
        assert!(gaps(5, 30, 0, 50, 52).is_empty());
        assert!(gaps(0, 20, 0, 5, 11).is_empty());
    }
}
