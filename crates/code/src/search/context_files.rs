//! Project-local function retrieval for compact source excerpts. Compare
//! BM25 scores within each query, never raw scores across vocabularies.
use super::{
    CodeContext, CodeIndex, Hit, Location, Query, Results, Verified, Visibility,
    context::TARGET_FILES, context_concepts, digest, lexical_views, literal, location, query_terms,
    read, terms, verify,
};
use crate::postings::Lookup;
use anyhow::Result;
use rusqlite::OptionalExtension;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::Path,
};

const SHALLOW_SYMBOLS: usize = 12;
const CANDIDATE_SYMBOLS: usize = 48;

// Matching a phrase and its joined spelling covers both tokenized names
// and unsplit compounds. Don't manufacture phrase pairs across synonyms.
fn queries(task: &str, prompt: &str) -> (Vec<String>, Vec<Vec<String>>) {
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
    let expressions = [all, repeated, ordered, literal, native]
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
        .collect();
    (expressions, groups)
}

// Match the file order used by collect_context. A second definition in
// the same file must not consume a slot or move the page boundary.
pub(super) fn first_in_files(hits: &[Hit]) -> impl Iterator<Item = (usize, &Hit)> {
    let mut seen = HashSet::new();
    hits.iter()
        .enumerate()
        .filter(move |(_, h)| seen.insert(h.location.path.as_str()))
}

fn same_definition(a: &Location, b: &Location) -> bool {
    a.path == b.path && a.name == b.name && a.kind == b.kind && a.start == b.start && a.end == b.end
}

fn term_coverage(text: &str, normalized_prompt: &str) -> usize {
    let normalized = terms(text);
    let lower = text.to_ascii_lowercase();
    query_terms(normalized_prompt)
        .filter(|term| lower.contains(term) || normalized.split_whitespace().any(|w| w == *term))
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

struct Candidate {
    loc: Location,
    score: f64,
    best: f64,
    symbols: HashMap<(usize, usize), f64>,
}

#[derive(Default)]
struct FileScore {
    selection: f64,
    agreement: f64,
}

#[derive(Default)]
pub(super) struct Evidence {
    pub(super) symbols: Vec<Hit>,
    pub(super) numeric: Option<(String, usize)>,
    concepts: Vec<Vec<String>>,
    task: String,
    focused: Option<String>,
    scores: HashMap<String, FileScore>,
}

impl Evidence {
    pub(super) fn focused_terms(&self) -> Option<HashSet<&str>> {
        self.focused.as_deref().map(|s| query_terms(s).collect())
    }

    // Reuse an already verified excerpt only for the identical definition.
    // A neighboring overload or a range spilling outside the body cannot vote.
    fn snippet(&self, loc: &Location) -> &str {
        self.symbols
            .iter()
            .find(|s| {
                same_definition(&s.location, loc)
                    && s.snippet_start >= loc.start
                    && s.snippet_end <= loc.end
            })
            .map_or("", |s| s.snippet.as_str())
    }

    // Compare the last slot with one more page of verified representatives.
    // A matching pair is worth at most half a normalized view. Keep ties in
    // retrieval order, and never demote a file above the boundary.
    fn select(&self, hits: &mut [Hit]) {
        let end = self.scores.len().min(hits.len()).min(2 * TARGET_FILES);
        if end <= TARGET_FILES || self.concepts.len() < 2 {
            return;
        }
        if hits[..end]
            .iter()
            .any(|h| !self.scores.contains_key(&h.location.path))
            || context_concepts::names_topic(&hits[TARGET_FILES - 1].location, &self.concepts)
        {
            return;
        }
        let covered: Vec<_> = hits[..TARGET_FILES]
            .iter()
            .map(|h| terms(&format!("{} {}", h.location.path, h.location.name)))
            .collect();
        let boundary = &mut hits[TARGET_FILES - 1..end];
        let score = |hit: &Hit| self.scores[&hit.location.path].selection;
        let cutoff = score(&boundary[0]);
        let winner = boundary
            .iter()
            .take_while(|h| score(h) + context_concepts::PHRASE_VOTE > cutoff)
            .enumerate()
            .position(|(i, h)| {
                let loc = &h.location;
                let labels = if i == 0 { &[][..] } else { &covered };
                context_concepts::corroborated(loc, labels, self.snippet(loc), &self.concepts)
            });
        if let Some(i) = winner {
            boundary[..=i].rotate_right(1);
        }
    }

    // Give the independent symbol search one chance at the boundary. A
    // definition corroborated by both searches is already a strong candidate,
    // even if it only becomes the first file after source-based reranking.
    fn recover(
        &mut self,
        index: &CodeIndex<'_>,
        result: &mut Results,
        query: &Query<'_>,
        prompt: &str,
    ) -> Result<()> {
        let page: Vec<_> = first_in_files(&result.hits).take(TARGET_FILES).collect();
        let Some(&(at, last)) = page.get(TARGET_FILES - 1) else {
            return Ok(());
        };
        let boundary = &last.location;
        let shallow = &self.symbols[..SHALLOW_SYMBOLS.min(self.symbols.len())];
        if !self.scores.contains_key(&boundary.path)
            || context_concepts::names_topic(boundary, &self.concepts)
            || shallow
                .iter()
                .any(|h| same_definition(boundary, &h.location))
        {
            return Ok(());
        }
        let named: HashSet<_> = query
            .retrieval
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| super::intent::compound_identifier(s))
            .collect();
        if named.contains(boundary.name.rsplit("::").next().unwrap()) {
            return Ok(());
        }
        let norm = terms(prompt);
        let words: HashSet<_> = query_terms(&norm).map(super::stem).collect();
        let support = |s: &str| {
            let normalized = context_concepts::code_terms(s);
            query_terms(&normalized)
                .map(super::stem)
                .filter(|w| words.contains(w))
                .collect::<HashSet<_>>()
                .len()
        };
        let cutoff = support(&boundary.name);
        let candidates = shallow.iter().enumerate().filter(|(i, h)| {
            let loc = &h.location;
            if !matches!(loc.kind.as_str(), "function" | "constant" | "type")
                || query.excludes(&loc.path)
                || query.excluded_name(&loc.name)
                || query.source.deprioritize(&loc.path)
                || crate::navigation::test_file(&loc.path)
                || page.iter().any(|(_, p)| p.location.path == loc.path)
                || !result.checked.get(&loc.path).is_some_and(Option::is_some)
            {
                return false;
            }
            let name = loc.name.rsplit("::").next().unwrap();
            // Require two independent words in the operation itself. A
            // receiver or directory alone cannot justify replacing a file.
            if named.contains(name) {
                return true;
            }
            // Extra methods on a receiver already represented in the page
            // can crowd out a different component of the question.
            if let Some((owner, _)) = loc.name.rsplit_once("::")
                && page.iter().any(|(_, p)| {
                    p.location
                        .name
                        .rsplit_once("::")
                        .is_some_and(|(other, _)| other == owner)
                })
            {
                return false;
            }
            (*i < 2 || (*i < TARGET_FILES && loc.kind == "constant"))
                && support(name) >= 2
                && support(&loc.name) > cutoff
        });
        for (_, h) in candidates {
            // A test inside a production file can have a perfect lexical
            // match. Check the actual symbol before using the file slot.
            let loc = &h.location;
            let production: bool = index
                .db
                .prepare_cached(
                    "SELECT EXISTS(SELECT 1 FROM code_file f JOIN code_symbol s ON s.file=f.id
                 WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.qualified=?4
                 AND s.first_line=?5 AND s.last_line=?6 AND s.kind=?7 AND s.is_test=0)",
                )?
                .query_row(
                    rusqlite::params![
                        index.project,
                        loc.path,
                        result.checked[&loc.path],
                        loc.name,
                        loc.start as i64,
                        loc.end as i64,
                        loc.kind
                    ],
                    |r| r.get(0),
                )?;
            if !production {
                continue;
            }
            self.scores.entry(h.location.path.clone()).or_default();
            result
                .hits
                .retain(|old| old.location.path != h.location.path);
            result.hits.insert(at, h.clone());
            break;
        }
        Ok(())
    }

    // Only reorder the already selected primary files. Voting after source
    // allocation keeps extra ranges and byte budgets independent of rank.
    pub(super) fn rerank(&self, out: &mut CodeContext, primary: usize, query: &HashSet<&str>) {
        let page = &out.targets[..primary];
        if primary < 2 || page.iter().any(|e| !self.scores.contains_key(&e.path)) {
            return;
        }
        let focused = self.focused_terms();
        let query = focused.as_ref().unwrap_or(query);
        // Share one vote across distinct query terms visible in the returned
        // source. IDF is local to this page. Repeated windows, mentions and
        // words common to all files cannot add support.
        let mut counts = HashMap::new();
        let mut files = Vec::new();
        for item in page {
            let mut words = BTreeSet::new();
            for excerpt in out.targets.iter().filter(|e| e.path == item.path) {
                let text = terms(&excerpt.snippet);
                words.extend(query_terms(&text).filter_map(|w| query.get(w).copied()));
            }
            for &word in &words {
                *counts.entry(word).or_insert(0usize) += 1;
            }
            files.push(words);
        }
        let support: Vec<f64> = files
            .iter()
            .map(|words| {
                words
                    .iter()
                    .map(|w| (primary as f64 / counts[w] as f64).ln())
                    .sum()
            })
            .collect();
        let total: f64 = support.iter().sum();
        let concepts = context_concepts::support(page, &self.concepts, &self.task);
        let mut order: Vec<_> = page
            .iter()
            .zip(support)
            .zip(concepts)
            .map(|((e, weight), alignment)| {
                let share = if total > 0. { weight / total } else { 0. };
                (e.rank, self.scores[&e.path].agreement + share + alignment)
            })
            .collect();
        let pinned = self.numeric.as_ref().and_then(|(path, n)| {
            page.iter()
                .find(|e| e.path == *path && (e.start..=e.end).contains(n))
                .map(|e| e.rank)
        });
        order.sort_by(|a, b| {
            (Some(b.0) == pinned)
                .cmp(&(Some(a.0) == pinned))
                .then_with(|| b.1.total_cmp(&a.1))
        });
        // Preserve rank gaps (e.g. tests) and give all windows of a file its
        // new primary rank. Supplemental ranges stay in planner order.
        let ranks: HashMap<_, _> = order
            .iter()
            .zip(page)
            .map(|((old, _), e)| (*old, e.rank))
            .collect();
        for e in out.targets.iter_mut().chain(&mut out.related_definitions) {
            e.rank = ranks[&e.rank];
        }
        out.targets[..primary].sort_by_key(|e| e.rank);
    }
}

type FunctionView = Vec<(Location, String, f64)>;

impl CodeIndex<'_> {
    fn function_views(&self, views: &[String]) -> Result<Vec<FunctionView>> {
        // Keep document ownership, independent FTS scans and symbol hydration
        // on the same snapshot. Release it before checking the working tree.
        let _snapshot = self
            .db
            .is_autocommit()
            .then(|| self.db.unchecked_transaction())
            .transpose()?;
        let lookup = self.document_lookup()?;
        let mut output = Vec::new();
        let read = |row: &rusqlite::Row| {
            Ok((
                location(row)?,
                row.get::<_, String>(5)?,
                -row.get::<_, f64>(6)?,
            ))
        };
        if lookup == Lookup::Single
            && views.len() > 1
            && let Some(scores) = lexical_views::Scores::<5>::collect(
                self.db,
                lexical_views::Source::Definitions,
                views,
            )?
        {
            let mut stmt = self.db.prepare_cached(
                "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,?3
                 FROM code_symbol s JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND s.id=?2 AND s.kind='function' AND s.is_test=0",
            )?;
            for i in 0..views.len() {
                let mut view = Vec::new();
                for (id, score) in scores.ranked(i, crate::postings::DEFINITION_LIMIT) {
                    if let Some(hit) = stmt
                        .query_row(rusqlite::params![self.project, id, score], read)
                        .optional()?
                    {
                        view.push(hit);
                        if view.len() == crate::postings::DEFINITION_LIMIT {
                            break;
                        }
                    }
                }
                output.push(view);
            }
            return Ok(output);
        }
        let join = match lookup {
            Lookup::Single | Lookup::Local => "s.id=+p.rowid",
            Lookup::Scoped => "s.project=?1 AND coalesce(s.fts,s.id)=+p.rowid",
            Lookup::Mapped => "coalesce(s.fts,s.id)=+p.rowid",
        };
        // Let SQLite keep a bounded top-k after project and kind filtering.
        // ORDER BY the virtual rank column sorts all FTS matches first.
        let sql = format!(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,bm25(code_terms) AS score
            FROM code_terms p CROSS JOIN code_symbol s ON {join}
            CROSS JOIN code_file f ON f.id=s.file
            WHERE f.project=?1 AND code_terms MATCH ?2 AND s.kind='function' AND s.is_test=0
            ORDER BY score,p.rowid LIMIT ?3"
        );
        let mut stmt = self.db.prepare_cached(&sql)?;
        for expr in views {
            output.push(
                stmt.query_map(
                    rusqlite::params![self.project, expr, crate::postings::DEFINITION_LIMIT as i64],
                    read,
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?,
            );
        }
        Ok(output)
    }

    fn function_candidates(
        &self,
        query: &Query<'_>,
        views: &[String],
        result: &mut Results,
        verified: &mut Verified,
    ) -> Result<Option<HashMap<String, FileScore>>> {
        let mut files = HashMap::<String, Candidate>::new();
        let root = Path::new(self.project);
        for hits in self.function_views(views)? {
            verified
                .allowed
                .prime(hits.iter().map(|(loc, _, _)| loc.path.as_str()))?;
            let mut seen = HashSet::new();
            let mut definitions = HashSet::new();
            let mut peak = None;
            for (loc, hash, strength) in hits {
                let path = &loc.path;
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
                if !verify(verified, root, path, hash.clone())?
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
                // A parser may emit multiple definitions on one source line.
                // Each range can supply at most one vote in the same view.
                if !definitions.insert((path.clone(), loc.start, loc.end)) {
                    continue;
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
        verified.allowed.wait()?;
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
        let literal_match = !exact.is_empty();
        let mut scores = HashMap::new();
        let mut leaders: Vec<_> = exact.into_iter().map(|(_, h)| h).collect();
        // collect_context rechecks the digest and admissibility before reading
        // full lines. Do not overwrite the first snapshot or revive stale hits.
        for candidate in ranked.into_iter().take(CANDIDATE_SYMBOLS) {
            let loc = candidate.loc;
            if let Some(Some(hash)) = verified.checked.remove(&loc.path) {
                // Reward agreement on one function as well as on its file.
                // Several unrelated functions can otherwise win one view each.
                let support = candidate.symbols[&(loc.start, loc.end)];
                scores.insert(
                    loc.path.clone(),
                    FileScore {
                        selection: candidate.score + candidate.best,
                        agreement: candidate.score + support,
                    },
                );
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
                .drain()
                .filter_map(|(path, hash)| hash.is_none().then_some(path)),
        );
        // The new representatives can include competing cfg definitions.
        let explicit = query.resolve(&mut leaders, root, &result.checked)?;
        result.hits = leaders;
        // A protected literal is different from a project that simply has
        // no indexed functions. Constants can still compete in the latter.
        Ok((!explicit && !literal_match).then_some(scores))
    }

    fn merge_definition_fallback(
        &self,
        result: &mut Results,
        expanded: &[Hit],
        prompt: &str,
    ) -> Result<()> {
        // function_candidates already retained all eligible fallback paths.
        // Only a top translated file outside the current page may compete.
        // Narrow the list before reading the last function, then verify its
        // source once for all challengers in this request.
        let page: Vec<_> = first_in_files(&result.hits).take(TARGET_FILES).collect();
        let Some(&(at, last)) = page.get(TARGET_FILES - 1) else {
            return Ok(());
        };
        let mut translated = HashSet::new();
        for (_, h) in first_in_files(expanded).take(TARGET_FILES) {
            // Keep an implementation independently selected by both routes.
            // Another symbol on the same path does not establish agreement.
            if last.location.kind == "function" && same_definition(&h.location, &last.location) {
                return Ok(());
            }
            translated.insert(h.location.path.as_str());
        }
        let mut challengers = expanded
            .iter()
            .filter(|h| {
                h.location.kind != "function"
                    && translated.contains(h.location.path.as_str())
                    && !page
                        .iter()
                        .any(|(_, member)| member.location.path == h.location.path)
            })
            .peekable();
        if challengers.peek().is_none() {
            return Ok(());
        }
        let root = Path::new(self.project);
        let normalized = terms(prompt);
        let coverage = |h| -> Result<usize> {
            Ok(term_coverage(
                &hit_evidence(root, h, &result.checked)?,
                &normalized,
            ))
        };
        let cutoff = coverage(last)?;
        for hit in challengers {
            if coverage(hit)? > cutoff {
                // No occurrence of this path precedes `at`. A lower-ranked
                // function on the same path must not hide the definition.
                result
                    .hits
                    .retain(|existing| existing.location.path != hit.location.path);
                result.hits.insert(at, hit.clone());
                break;
            }
        }
        Ok(())
    }

    pub(super) fn compact_candidates(
        &self,
        raw: &str,
        parsed: &Query<'_>,
    ) -> Result<(Results, String, Option<Evidence>)> {
        let task = parsed.retrieval.trim();
        let quantities = super::quantity::Quantity::parse(task);
        let prose = parsed.source.files.is_empty()
            && parsed.rejected.is_empty()
            && (task.chars().any(super::han)
                || (!literal::identifier(task)
                    && (!quantities.is_empty() || query_terms(&terms(task)).take(3).count() >= 3)));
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
        // Keep the complete translated prompt for source allocation. Only the
        // function votes and the final term vote share the question focus.
        let focus = super::context_focus::question(task, &symbols, task != prompt);
        let focused = (focus != task).then(|| {
            if task == prompt {
                focus.to_owned()
            } else {
                crate::dictionary::translate(focus, false).prompt(focus)
            }
        });
        let (views, concepts) = queries(focus, focused.as_deref().unwrap_or(&prompt));
        let mut verified =
            Verified::from_visibility(Visibility::start(Path::new(self.project), false)?);
        let scores = self.function_candidates(parsed, &views, &mut result, &mut verified)?;
        let may_rerank = scores.is_some();
        let mut evidence = Evidence {
            symbols,
            scores: scores.unwrap_or_default(),
            concepts,
            task: task.to_owned(),
            focused: focused.as_deref().map(terms),
            numeric: None,
        };
        evidence.select(&mut result.hits);
        // Compare translated types, enums and constants against the actual
        // last function, before a different representative can hide them.
        if prompt != task {
            self.merge_definition_fallback(&mut result, &evidence.symbols, &prompt)?;
        }
        if may_rerank && !parsed.quoted_call && parsed.requested.is_empty() && quantities.is_empty()
        {
            evidence.recover(
                self,
                &mut result,
                parsed,
                focused.as_deref().unwrap_or(&prompt),
            )?;
        }
        // Explicit scope, quoted literals and direct lookups retain priority.
        if may_rerank
            && !parsed.quoted_call
            && parsed.requested.is_empty()
            && let [quantity] = quantities.as_slice()
        {
            evidence.numeric = self.numeric_evidence(
                parsed,
                *quantity,
                &prompt,
                &evidence.concepts,
                &mut result,
                &mut verified,
            )?;
        }
        Ok((result, prompt, Some(evidence)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ContextExcerpt;

    fn function(path: &str, name: &str, start: usize) -> Hit {
        let mut hit = literal::line_hit(path, name, start, String::new());
        hit.location.kind = "function".into();
        hit
    }

    #[test]
    fn recovery_requires_verified_support_and_protects_agreement() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut result = literal::search(root.path(), &["unused.rs".into()], "test", 4)?;
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, "repo");
        db.execute_batch(
            "CREATE TABLE code_file(id,project,path,digest);
            CREATE TABLE code_symbol(file,qualified,first_line,last_line,kind,is_test);
            INSERT INTO code_file VALUES(1,'repo','spool.rs','verified');
            INSERT INTO code_symbol VALUES(1,'flush_queue',7,7,'function',1);",
        )?;
        let last = function("d.rs", "open", 2);
        let target = function("spool.rs", "flush_queue", 7);
        result.hits = vec![
            function("a.rs", "run", 1),
            function("a.rs", "other", 9),
            function("b.rs", "main", 1),
            function("c.rs", "init", 1),
            last.clone(),
            function("spool.rs", "write", 1),
        ];
        let mut evidence = Evidence {
            symbols: vec![target.clone()],
            ..Default::default()
        };
        evidence.scores.insert("d.rs".into(), FileScore::default());
        let prompt = "where does the queue flush";
        let query = Query::parse(prompt);
        evidence.recover(&index, &mut result, &query, prompt)?;
        assert_eq!(result.hits[4].location.path, "d.rs");
        result
            .checked
            .insert("spool.rs".into(), Some("verified".into()));
        evidence.symbols.push(last);
        evidence.recover(&index, &mut result, &query, prompt)?;
        assert_eq!(result.hits[4].location.path, "d.rs");
        evidence.symbols.pop();
        evidence.recover(&index, &mut result, &query, prompt)?;
        assert_eq!(result.hits[4].location.path, "d.rs");
        db.execute("UPDATE code_symbol SET is_test=0", [])?;
        db.execute(
            "INSERT INTO code_symbol VALUES(1,'test_flush_queue',15,15,'function',1)",
            [],
        )?;
        evidence
            .symbols
            .insert(0, function("spool.rs", "test_flush_queue", 15));
        evidence.recover(&index, &mut result, &query, "where does the queue start")?;
        assert_eq!(result.hits[4].location.path, "d.rs");
        evidence.recover(&index, &mut result, &query, prompt)?;
        assert_eq!(result.hits[4].location.name, "flush_queue");
        assert_eq!(result.hits[5].location.path, "d.rs");
        assert_eq!(result.hits.len(), 6);
        Ok(())
    }

    #[test]
    fn translated_fallback_preserves_an_independently_selected_definition() -> Result<()> {
        let root = tempfile::tempdir()?;
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.path().to_str().unwrap());
        let mut result = literal::search(root.path(), &["unused.rs".into()], "test", 4)?;
        let last = function("transport.rs", "send", 7);
        let mut field = literal::line_hit("options.rs", "Mailbox::limit", 1, "limit: u32".into());
        field.location.kind = "field".into();
        result.hits = vec![
            function("a.rs", "write", 1),
            function("a.rs", "read", 5),
            function("b.rs", "open", 1),
            function("c.rs", "close", 1),
            last.clone(),
            function("options.rs", "save", 9),
        ];
        let mut expanded = [field, last];
        let prompt = "send mailbox limit";
        index.merge_definition_fallback(&mut result, &expanded, prompt)?;
        assert_eq!(result.hits[4].location.name, "send");
        // A same-name overload does not protect the fourth file. Keep the
        // stronger field as its file's only representative, after three paths.
        expanded[1] = function("transport.rs", "send", 15);
        index.merge_definition_fallback(&mut result, &expanded, prompt)?;
        assert_eq!(result.hits[4].location.name, "Mailbox::limit");
        assert_eq!(result.hits[5].location.name, "send");
        assert_eq!(result.hits.len(), 6);
        Ok(())
    }

    #[test]
    fn only_a_close_corroborated_function_can_take_the_last_slot() {
        let mut hits = vec![
            function("a.rs", "write", 1),
            function("b.rs", "save", 1),
            function("c.rs", "close", 1),
            function("d.rs", "clear", 1),
            function("e.rs", "Cache::reset", 1),
            function("f.rs", "Worker::flush", 7),
        ];
        let scores = hits
            .iter()
            .zip([4., 3.8, 3.4, 3., 2.9, 2.6])
            .map(|(h, selection)| {
                (
                    h.location.path.clone(),
                    FileScore {
                        selection,
                        agreement: selection,
                    },
                )
            })
            .collect();
        let mut evidence = Evidence {
            symbols: hits[4..].to_vec(),
            concepts: vec![vec!["flush".into()], vec!["cache".into()]],
            scores,
            ..Evidence::default()
        };
        for h in &mut evidence.symbols {
            h.snippet = "flushCache();".into();
        }
        let paths = |hits: &[Hit]| {
            hits.iter()
                .map(|h| h.location.path.clone())
                .collect::<Vec<_>>()
        };
        let original = paths(&hits);
        // A receiver alone, an adjacent overload and a score tie cannot win.
        evidence.symbols[1].location.start = 6;
        evidence.select(&mut hits);
        assert_eq!(paths(&hits), original);
        evidence.symbols[1].location.start = 7;
        evidence.symbols[1].snippet_end += 1;
        evidence.select(&mut hits);
        assert_eq!(paths(&hits), original);
        evidence.symbols[1].snippet_end -= 1;
        evidence.scores.get_mut("f.rs").unwrap().selection = 2.5;
        evidence.select(&mut hits);
        assert_eq!(paths(&hits), original);
        evidence.scores.get_mut("f.rs").unwrap().selection = 2.6;
        evidence.select(&mut hits);
        assert_eq!(
            paths(&hits),
            ["a.rs", "b.rs", "c.rs", "f.rs", "d.rs", "e.rs"]
        );
    }

    #[test]
    fn shared_clues_explicit_routes_and_distant_files_cannot_displace_a_result() {
        let mut hits = (0..2 * TARGET_FILES)
            .map(|i| function(&format!("{i}.rs"), "write", 1))
            .collect::<Vec<_>>();
        hits.push(function("queue.rs", "drain", 1));
        let mut evidence = Evidence {
            concepts: vec![vec!["drain".into()], vec!["queue".into()]],
            scores: hits
                .iter()
                .map(|h| {
                    (
                        h.location.path.clone(),
                        FileScore {
                            selection: 1.,
                            agreement: 1.,
                        },
                    )
                })
                .collect(),
            ..Evidence::default()
        };
        evidence.select(&mut hits);
        assert_eq!(hits[TARGET_FILES - 1].location.path, "3.rs");
        hits.swap(TARGET_FILES, 2 * TARGET_FILES);
        hits[0].location.name = "drainQueue".into();
        evidence.select(&mut hits);
        assert_eq!(hits[TARGET_FILES - 1].location.path, "3.rs");
        hits[0].location.name = "write".into();
        let scores = std::mem::take(&mut evidence.scores);
        evidence.select(&mut hits);
        assert_eq!(hits[TARGET_FILES - 1].location.path, "3.rs");
        evidence.scores = scores;
        // A qualified topic on both path and name already earns a full
        // vote in the final ranking. Do not discard it for a half vote.
        hits[TARGET_FILES - 1] = function("drain.rs", "Drain::poll", 1);
        let score = evidence.scores.remove("3.rs").unwrap();
        evidence.scores.insert("drain.rs".to_owned(), score);
        evidence.select(&mut hits);
        assert_eq!(hits[TARGET_FILES - 1].location.path, "drain.rs");
        hits[TARGET_FILES - 1].location.name = "poll".into();
        evidence.select(&mut hits);
        assert_eq!(hits[TARGET_FILES - 1].location.path, "queue.rs");
    }

    #[test]
    fn direct_and_scoped_views_filter_before_limiting() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        crate::postings::migrate(&db)?;
        db.execute_batch(
            "INSERT INTO code_file VALUES(1,'repo','store.rs','hash');
             WITH RECURSIVE ids(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM ids WHERE i<320)
             INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,is_test,project)
             SELECT i,1,'load','load',CASE WHEN i<=80 THEN 'type' ELSE 'function' END,
                    i,i,'','',i BETWEEN 81 AND 160,'repo' FROM ids;
             INSERT INTO code_terms(rowid,symbol,body) SELECT id,name,'open store' FROM code_symbol;
             INSERT INTO code_terms(rowid,symbol,body) VALUES(0,'open','open store');",
        )?;
        let index = CodeIndex::new(&db, "repo");
        let views = [
            r#""open" OR "open store""#.to_owned(),
            r#""load""#.to_owned(),
        ];
        let run = || -> Result<Vec<Vec<_>>> {
            Ok(index
                .function_views(&views)?
                .into_iter()
                .map(|hits| {
                    hits.into_iter()
                        .map(|(loc, _, strength)| (loc.start, strength))
                        .collect()
                })
                .collect())
        };
        let direct = run()?;
        for view in &direct {
            assert_eq!(view.len(), crate::postings::DEFINITION_LIMIT);
            assert_eq!(view[0].0, 161);
        }
        db.execute_batch("INSERT INTO code_file VALUES(2,'other','store.rs','hash');")?;
        assert_eq!(direct, run()?);
        db.execute_batch("UPDATE code_symbol SET fts=id WHERE project='repo';")?;
        assert_eq!(index.document_lookup()?, Lookup::Scoped);
        assert_eq!(direct, run()?);
        Ok(())
    }

    #[test]
    fn phrases_follow_source_order_and_never_interpret_query_syntax() {
        let q = "openCache \" OR (archive-file*)";
        let (views, _) = queries(q, q);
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
        assert!(queries(task, task).0.iter().all(|q| !q.contains("cache")));
        assert!(
            queries(task, "缓存文件 cache file")
                .0
                .iter()
                .any(|q| q.contains("cache"))
        );
    }

    fn excerpt(path: &str, rank: usize, snippet: &str) -> ContextExcerpt {
        ContextExcerpt {
            path: path.into(),
            rank,
            snippet: snippet.into(),
            name: String::new(),
            start: 1,
            end: 1,
            omitted_ranges: vec![],
        }
    }

    #[test]
    fn only_distinct_visible_terms_move_primary_files_and_all_their_ranks() {
        let mut page = CodeContext {
            targets: vec![
                excerpt("a.rs", 1, "send send shared"),
                excerpt("b.rs", 3, "shared send"),
                excerpt("a.rs", 1, "send shared"),
                excerpt("b.rs", 3, "checkParcel"),
            ],
            related_definitions: vec![excerpt("a.rs", 1, "parcel")],
            relevant_tests: vec![excerpt("test.rs", 2, "parcel")],
            stale: vec![],
            truncated: false,
            literal_only: false,
            semantic: false,
            offline: false,
        };
        let mut evidence = Evidence::default();
        let query = HashSet::from(["shared", "send", "parcel"]);
        // An explicit route or an unscored fallback cannot be displaced.
        evidence.scores.insert(
            "b.rs".into(),
            FileScore {
                selection: 2.,
                agreement: 2.,
            },
        );
        evidence.rerank(&mut page, 2, &query);
        assert_eq!(page.targets[0].path, "a.rs");
        evidence.scores.insert(
            "a.rs".into(),
            FileScore {
                selection: 2.5,
                agreement: 2.5,
            },
        );
        evidence.rerank(&mut page, 2, &HashSet::from(["shared", "send"]));
        assert_eq!(page.targets[0].path, "a.rs");
        evidence.rerank(&mut page, 2, &query);
        assert_eq!(
            page.targets
                .iter()
                .map(|e| (e.path.as_str(), e.rank))
                .collect::<Vec<_>>(),
            [("b.rs", 1), ("a.rs", 3), ("a.rs", 3), ("b.rs", 1)]
        );
        assert_eq!(page.related_definitions[0].rank, 3);
        assert_eq!(page.relevant_tests[0].rank, 2);
    }
}
