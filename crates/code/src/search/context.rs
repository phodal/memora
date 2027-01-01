//! Compact, project-bound edit evidence. Preserve source coordinates across file reranking.
use super::{CodeIndex, digest, read};
use anyhow::Result;
mod layout;
mod links;
use layout::syntax_layout;
use memora_storage::sensitive;
use rusqlite::params;
use serde::Serialize;
use std::{collections::HashSet, path::Path};

pub(super) const TARGET_FILES: usize = 4;
const DEFAULT_SOURCE_BYTES: usize = 8192;
const MAX_SOURCE_BYTES: usize = 24576;
const MAX_EXCERPT_BYTES: usize = 3072;
// Match the default compact response budget when adding optional ranges.
// An explicit byte budget must still allow a larger page.
const DEFAULT_RESPONSE_TOKENS: usize = 4096;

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
        anyhow::ensure!(query.trim().len() <= 4096, "query exceeds 4096 bytes");
        let parsed = super::Query::parse(query.trim());
        let (mut results, prompt, evidence) = self.compact_candidates(query, &parsed)?;
        let ranked_files = evidence.is_some();
        let allow_branch = !results.semantic
            && !results.literal_only
            && parsed.source.files.is_empty()
            && parsed.requested.is_empty()
            && parsed.rejected.is_empty()
            && !parsed.quoted_call
            && !super::literal::identifier(query.trim());
        results.prefer_source(query);
        let mut out = CodeContext {
            targets: vec![],
            related_definitions: vec![],
            relevant_tests: vec![],
            truncated: false,
            literal_only: results.literal_only,
            semantic: results.semantic,
            offline: results.offline,
            stale: std::mem::take(&mut results.stale),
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
        let terms: HashSet<_> = super::query_terms(&normalized).collect();
        let focused = evidence.as_ref().and_then(|e| e.focused_terms());
        let mut windows = Vec::new();
        let mut definitions = Vec::new();
        let mut branch = None;
        let mut snapshots = Vec::new();
        let follow = !expand
            && !results.semantic
            && !results.literal_only
            && parsed.rejected.is_empty()
            && !parsed
                .source
                .files
                .iter()
                .any(|(path, direct)| *direct && results.checked.contains_key(path))
            && !parsed.quoted_call
            && !super::literal::identifier(query.trim())
            && terms.len() >= 3;
        let mut min_block_cost = usize::MAX;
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
        for (index, hit) in std::mem::take(&mut results.hits).into_iter().enumerate() {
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
            let layout = std::cell::LazyCell::new(|| {
                syntax_layout(&path, source.as_deref().unwrap_or_default(), lines.len())
            });
            let numeric = evidence
                .as_ref()
                .and_then(|e| e.numeric.as_ref())
                .filter(|(file, _)| *file == path)
                .map(|(_, line)| *line);
            if !results.literal_only
                && let Some(src) = source.as_deref()
            {
                // A direct symbol lookup must stay inside its definition
                // unless the caller requested additional source windows.
                if (ranked_files || expand || loc.kind != "function")
                    && display_source
                        .as_ref()
                        .is_some_and(|text| text.len() <= limit)
                {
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
                        let anchor = numeric.map(|n| (n, n)).or_else(|| {
                            ranked_files
                                .then(|| layout.focus(&lines, &terms, item.start, item.end))
                                .flatten()
                        });
                        if let Some((lo, hi, _)) = focused_window(
                            excerpt,
                            &terms,
                            limit,
                            &layout.cuts,
                            item.start - 1,
                            anchor,
                        ) {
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
            // A fully displayed file can still call a helper outside the
            // displayed range of another file. Keep it as a call origin.
            let hash = results.checked[&path].as_deref().unwrap();
            let mut capture = |display: Option<String>| {
                if follow
                    && src.len() <= 512 * 1024
                    && let Some(source) = display
                {
                    snapshots.push(links::Snapshot {
                        rank: index + 1,
                        hash: hash.to_owned(),
                        source,
                    });
                }
            };
            if covered.start() == &1 && *covered.end() >= lines.len() {
                capture(display_source);
                continue;
            }
            // The statement planner would reread and parse the selected
            // files. While the lines are already here, bound the cheapest
            // new excerpt. Later windows can only reduce the space left.
            let before = *covered.start() - 1;
            let after = *covered.end();
            if ranked_files && remaining > 0 {
                for line in lines[..before].iter().chain(&lines[after..]) {
                    if line.len() + 1 < min_block_cost
                        && let Some(cost) = crate::navigation::context_line_cost(line)
                    {
                        min_block_cost = cost;
                    }
                }
            }
            // The primary rank is file-diverse. Queue disjoint evidence only
            // from the same digest-checked, admissible, redacted snapshot.
            if (expand || ranked_files)
                && terms.len() >= 2
                && remaining > 0
                && src.len() <= 512 * 1024
            {
                for (offset, region) in [(0, &lines[..before]), (after, &lines[after..])] {
                    if let Some((lo, hi, score)) = best_window(
                        region,
                        &terms,
                        remaining.min(MAX_EXCERPT_BYTES),
                        &layout.cuts,
                        offset,
                    ) && score.0 >= 2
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
            let mut rows = stmt.query(params![self.project, path, hash])?;
            while let Some(row) = rows.next()? {
                let name: String = row.get(0)?;
                let start = row.get::<_, u32>(1)? as usize;
                if !names.contains(name.as_str()) || covered.contains(&start) || start == 0 {
                    continue;
                }
                let last = row.get::<_, u32>(2)? as usize;
                // Stop at the primary excerpt, even for an enclosing type.
                let stop = if start < *covered.start() {
                    last.min(covered.start() - 1)
                } else {
                    last
                };
                let mut end = start - 1;
                let mut left = remaining.min(MAX_EXCERPT_BYTES);
                for line in lines.iter().take(stop).skip(start - 1) {
                    let cost = line.len() + usize::from(end >= start);
                    if cost > left {
                        break;
                    }
                    left -= cost;
                    end += 1;
                }
                out.truncated |= end < last;
                if end < start {
                    continue;
                }
                let snippet = lines[start - 1..end].join("\n");
                if sensitive(&snippet)
                    || definitions.len() >= TARGET_FILES
                    || definitions.iter().any(|d: &ContextExcerpt| {
                        d.path == path && d.start <= end && start <= d.end
                    })
                {
                    out.truncated = true;
                    continue;
                }
                definitions.push(ContextExcerpt {
                    rank: index + 1,
                    path: path.clone(),
                    name,
                    start,
                    end,
                    snippet,
                    omitted_ranges: gaps(start, last, 0, start, end),
                });
            }
            // A strongly named write can live outside the chosen symbol.
            // Do not widen a bare lookup or scan a new file for it.
            if allow_branch
                && branch.is_none()
                && src.len() <= 512 * 1024
                && (ranked_files || (out.targets.len() == 1 && terms.len() >= 3))
            {
                let primary = out.targets.last().unwrap();
                let request = layout::Request {
                    source: src,
                    names: &names,
                    terms: focused.as_ref().unwrap_or(&terms),
                    definitions: &definitions,
                    wrapper: loc.kind == "function"
                        && loc.start == primary.start
                        && loc.end == primary.end
                        && primary.end - primary.start <= 5,
                };
                branch = layout.supplement(self, primary, &lines, hash, request)?;
            }
            capture(display_source);
        }
        // Primary files get their share first. Charge only complete lines
        // from the remaining budget for explicitly named definitions.
        for mut item in definitions {
            if item.snippet.len() > remaining {
                out.truncated = true;
                let Some(end) = item
                    .snippet
                    .match_indices('\n')
                    .map(|(i, _)| i)
                    .take_while(|&i| i <= remaining)
                    .last()
                else {
                    continue;
                };
                item.snippet.truncate(end);
                let last = item.omitted_ranges.last().map_or(item.end, |gap| gap[1]);
                item.end = item.start + item.snippet.split('\n').count() - 1;
                item.omitted_ranges = gaps(item.start, last, 0, item.start, item.end);
            }
            remaining -= item.snippet.len();
            out.related_definitions.push(item);
        }
        windows.sort_by_key(|(score, item)| (std::cmp::Reverse(*score), item.rank));
        // Reserve a lexical view for concentrated matches outside the
        // primary definitions. Share the remaining space across files and
        // let the statement planner fill the rest without repeating lines.
        let primary = out.targets.len();
        // Leave room for a small corroborated branch when a lower-priority
        // lexical excerpt can be shortened without losing its evidence.
        let overlaps = |item: &ContextExcerpt, out: &CodeContext| {
            out.targets
                .iter()
                .chain(&out.related_definitions)
                .any(|e| e.path == item.path && e.start <= item.end && item.start <= e.end)
        };
        if let Some(item) = &branch
            && (item.snippet.len() > remaining
                || overlaps(item, &out)
                || crate::navigation::token_count(&serde_json::to_string(item)?) > 128)
        {
            branch = None;
        }
        let reserve = branch.as_ref().map_or(0, |item| item.snippet.len());
        let available = remaining - reserve;
        let share = available / primary.max(1);
        for (_, mut item) in windows {
            if out
                .related_definitions
                .iter()
                .any(|d| d.path == item.path && d.start <= item.end && item.start <= d.end)
            {
                continue;
            }
            let limit = if ranked_files { share } else { remaining };
            if item.snippet.len() > limit {
                let region: Vec<_> = item.snippet.split('\n').collect();
                out.truncated = true;
                // A small share may not fit even one supporting line. Use
                // spare bytes only if the smaller window lost its evidence.
                let fit =
                    |bytes| best_window(&region, &terms, bytes, &[], 0).filter(|w| w.2.0 >= 2);
                let Some((lo, hi, _)) = fit(limit)
                    .or_else(|| (limit < available).then(|| fit(available)).flatten())
                    .or_else(|| (available < remaining).then(|| fit(remaining)).flatten())
                else {
                    continue;
                };
                item.end = item.start + hi - 1;
                item.start += lo;
                item.snippet = region[lo..hi].join("\n");
            }
            if item.snippet.len() > remaining || sensitive(&item.snippet) {
                out.truncated = true;
                continue;
            }
            remaining -= item.snippet.len();
            out.targets.push(item);
            if ranked_files {
                break;
            }
        }
        if let Some(item) = branch
            && item.snippet.len() <= remaining
            && !overlaps(&item, &out)
        {
            let cost = item.snippet.len();
            out.related_definitions.push(item);
            if expand
                || crate::navigation::token_count(&serde_json::to_string(&out)?)
                    <= DEFAULT_RESPONSE_TOKENS
            {
                remaining -= cost;
                out.truncated = true;
            } else {
                out.related_definitions.pop();
            }
        }
        links::append(
            self,
            &mut out,
            &snapshots,
            &names,
            focused.as_ref().unwrap_or(&terms),
            &mut remaining,
        )?;
        if let Some(mut evidence) = evidence {
            if remaining >= min_block_cost && primary > 0 {
                results.hits = std::mem::take(&mut evidence.symbols);
                crate::navigation::append_context_blocks(
                    self,
                    (query, &prompt),
                    &results,
                    &mut out,
                    remaining,
                    (!expand).then_some(DEFAULT_RESPONSE_TOKENS),
                )?;
            }
            evidence.rerank(&mut out, primary, &terms);
        }
        out.stale.sort();
        out.stale.dedup();
        Ok(out)
    }
}

// Slide over complete lines in linear time. Prefer distinct query terms,
// then repeated evidence on separate lines. On ties, cut fewer syntax nodes.
// Ranges are zero-based and half-open until serialized as source coordinates.
fn best_window(
    lines: &[&str],
    terms: &HashSet<&str>,
    budget: usize,
    cuts: &[usize],
    offset: usize,
) -> Option<(usize, usize, (usize, usize))> {
    focused_window(lines, terms, budget, cuts, offset, None)
}

fn focused_window(
    lines: &[&str],
    terms: &HashSet<&str>,
    budget: usize,
    cuts: &[usize],
    offset: usize,
    anchor: Option<(usize, usize)>,
) -> Option<(usize, usize, (usize, usize))> {
    if (terms.is_empty() && anchor.is_none()) || budget == 0 {
        return None;
    }
    let mut active = std::collections::VecDeque::new();
    let mut counts = std::collections::HashMap::new();
    let mut starts = std::collections::VecDeque::<(usize, usize)>::new();
    let (mut size, mut support, mut bytes) = (0, 0, 0);
    let mut best = None;
    let mut high = None;
    let cut = |i: usize| cuts.get(offset + i).copied().unwrap_or_default();
    for (i, line) in lines.iter().enumerate() {
        let normalized = super::terms(line);
        let mut words = Vec::new();
        for word in super::query_terms(&normalized).filter_map(|w| terms.get(w).copied()) {
            if !words.contains(&word) {
                words.push(word);
            }
        }
        for &w in &words {
            *counts.entry(w).or_insert(0usize) += 1;
        }
        support += words.len();
        size += line.len() + 1;
        active.push_back((words, bytes));
        bytes += line.len() + 1;
        let hi = i + 1;
        while size > budget + 1 {
            size -= lines[hi - active.len()].len() + 1;
            let (removed, _) = active.pop_front()?;
            support -= removed.len();
            for w in removed {
                let n = counts.get_mut(w)?;
                *n -= 1;
                if *n == 0 {
                    counts.remove(w);
                }
            }
        }
        let first = hi - active.len();
        let aligned = anchor.is_some_and(|(a, b)| offset + first < a && b <= offset + hi);
        if counts.is_empty() && !aligned {
            continue;
        }
        // Any start through the first match preserves all support. Keep a
        // monotone queue of cuts, preferring longer windows on equal cuts.
        // The first match is always the last queued start. Once it expires,
        // scan the next disjoint run of leading lines exactly once.
        while starts.front().is_some_and(|&(n, _)| n < first) {
            starts.pop_front();
        }
        if starts.is_empty() {
            for (j, (words, pos)) in active.iter().enumerate() {
                let n = first + j;
                while starts.back().is_some_and(|&(k, _)| cut(k) > cut(n)) {
                    starts.pop_back();
                }
                starts.push_back((n, *pos));
                if !words.is_empty() || anchor.is_some_and(|(a, _)| offset + n + 1 == a) {
                    break;
                }
            }
        }
        let &(lo, pos) = starts.front()?;
        let score = (counts.len(), support);
        let quality = (
            aligned,
            score,
            std::cmp::Reverse(cut(lo) + cut(hi)),
            bytes - pos,
        );
        if high.is_none_or(|q| quality > q) {
            high = Some(quality);
            best = Some((lo, hi, score));
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focused_window_keeps_the_whole_anchor_or_falls_back_to_lexical_evidence() {
        let lines = [
            "alpha beta",
            "a long intervening statement",
            "if ready",
            "run()",
        ];
        let budget = lines[2..].join("\n").len();
        let words = HashSet::from(["alpha", "beta"]);
        for terms in [&words, &HashSet::new()] {
            assert_eq!(
                focused_window(&lines, terms, budget, &[], 20, Some((23, 24))),
                Some((2, 4, (0, 0)))
            );
        }
        for span in [(23, 24), (22, 22), (1, 1), (25, 25)] {
            assert_eq!(
                focused_window(&lines, &words, budget - 1, &[], 20, Some(span)),
                Some((0, 1, (2, 2)))
            );
        }
        assert_eq!(
            focused_window(&lines, &words, 0, &[], 0, Some((3, 3))),
            None
        );
    }

    #[test]
    fn window_crosses_no_oversized_line_and_has_no_term_or_line_cutoff() {
        let mut lines = vec!["item"; 80];
        lines[0] = "alpha";
        lines[79] = "omega";
        let labels: Vec<_> = (0..90).map(|i| format!("label{i}")).collect();
        let mut words: HashSet<_> = labels.iter().map(String::as_str).collect();
        words.extend(["alpha", "omega"]);
        let bytes = lines.join("\n").len();
        assert_eq!(
            best_window(&lines, &words, bytes, &[], 0),
            Some((0, 80, (2, 2)))
        );
        assert_eq!(
            best_window(&lines, &words, bytes - 1, &[], 0).unwrap().2.0,
            1
        );
        assert_eq!(
            best_window(&["alpha", "oversized", "omega"], &words, 6, &[], 0)
                .unwrap()
                .2
                .0,
            1
        );
        assert_eq!(best_window(&["omega"], &words, 4, &[], 0), None);
    }

    #[test]
    fn syntax_boundaries_favor_a_complete_block() {
        let src = "fn first() {\n    work();\n}\nfn second() {\n    work();\n}";
        let cuts = &syntax_layout("src.rs", src, 6).cuts;
        assert!(cuts[1] > cuts[3]);
        let lines: Vec<_> = src.lines().collect();
        let window = best_window(
            &lines,
            &HashSet::from(["work"]),
            lines[..3].join("\n").len(),
            cuts,
            0,
        )
        .unwrap();
        assert_eq!((window.0, window.1), (0, 3));
    }

    #[test]
    fn skip_unmatched_prefix_when_it_splits_a_neighboring_function() {
        let src = "fn previous() {\n    other();\n}\nfn target() {\n    alpha(omega);\n}";
        let lines: Vec<_> = src.lines().collect();
        let cuts = &syntax_layout("lib.rs", src, lines.len()).cuts;
        let words = HashSet::from(["other", "alpha", "omega"]);
        let budget = lines[2..].join("\n").len();
        assert_eq!(
            best_window(&lines, &words, budget, cuts, 0),
            Some((3, 6, (2, 2)))
        );
        assert_eq!(
            best_window(&lines[1..], &words, budget, cuts, 1),
            Some((2, 5, (2, 2)))
        );
    }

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
