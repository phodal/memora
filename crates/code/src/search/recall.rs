//! Fuse independent evidence at the definition and file levels.
use super::{CodeIndex, Query, Scores, han, quantity::Quantity, terms};
use anyhow::Result;
use rusqlite::params;
use std::collections::{BTreeSet, HashMap, HashSet};

pub(super) fn rr(rank: usize) -> f32 {
    10. / (9. + rank as f32)
}

// A byte limit or identifier conjunction can add at most one vote.
// Normalize local IDF by the information of a singleton in the same
// candidate pool. File nominations must not affect that denominator.
fn constraint_weight(candidates: usize, matched: usize) -> f32 {
    if matched == 0 || matched >= candidates {
        return 1.;
    }
    let n = candidates as f64;
    1. + ((n / matched as f64).ln() / n.ln()) as f32
}

// Hill diversity of order two over the positive retrieval votes.
// An unrequested role contributes one opposing vote regardless of how
// many times that role was observed. A lone non-channel hit (e.g. a call
// site) still supplies one vote. This is a soft prior, never a filter.
fn role_weight(evidence: &[f32]) -> f32 {
    let (sum, squares) = evidence
        .iter()
        .filter(|&&x| x > 0.)
        .fold((0., 0.), |(sum, squares), &x| (sum + x, squares + x * x));
    let support = if squares > 0. {
        sum * sum / squares
    } else {
        1.
    };
    support / (support + 1.)
}

// Count different code clues in the same passage, ignoring repetitions.
// A quoted key and a qualified access are stronger together than either alone.
fn clues(task: &str, modules: bool) -> BTreeSet<&str> {
    task.split(|c: char| {
        han(c) || !c.is_alphanumeric() && !matches!(c, '_' | '.' | '\'' | '"' | '`')
    })
    .map(|s| s.trim_matches('.'))
    .filter(|s| {
        s.len() >= 3
            && ((s.contains('.') && !Quantity::decimal_unit(task, s))
                || (modules && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
                || matches!(s.as_bytes()[0], b'\'' | b'"' | b'`')
                    && s.as_bytes().first() == s.as_bytes().last())
    })
    .collect()
}

// One pass for the whole request. Distinct quotes for the same
// key are one observation, and overlapping keys retain their boundaries.
pub(super) struct Clues<'a> {
    patterns: Vec<(&'a str, Boundary)>,
    matcher: Option<aho_corasick::AhoCorasick>,
}

#[derive(Clone, Copy, Ord, PartialOrd, Eq, PartialEq)]
enum Boundary {
    Quoted,
    Word,
    Qualified,
}

impl<'a> Clues<'a> {
    pub(super) fn new(task: &'a str, modules: bool) -> Result<Self> {
        let patterns = clues(task, modules)
            .into_iter()
            .filter_map(|s| {
                if let Some(quote @ ('\'' | '"' | '`')) = s.chars().next() {
                    let key = s.trim_matches(quote);
                    return (!key.is_empty()).then_some((key, Boundary::Quoted));
                }
                Some((
                    s,
                    if s.contains('.') {
                        Boundary::Qualified
                    } else {
                        Boundary::Word
                    },
                ))
            })
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect::<Vec<_>>();
        let matcher = if patterns.is_empty() {
            None
        } else {
            Some(aho_corasick::AhoCorasick::new(
                patterns.iter().map(|p| p.0),
            )?)
        };
        Ok(Self { patterns, matcher })
    }

    pub(super) fn support(&self, body: &str) -> usize {
        let Some(matcher) = self.matcher.as_ref() else {
            return 0;
        };
        let mut found = HashSet::new();
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        for hit in matcher.find_overlapping_iter(body) {
            let id = hit.pattern().as_usize();
            if found.contains(&id) {
                continue;
            }
            let i = hit.start();
            let j = hit.end();
            let exact = match self.patterns[id].1 {
                Boundary::Quoted => {
                    i > 0
                        && matches!(body.as_bytes()[i - 1], b'\'' | b'"' | b'`')
                        && body.as_bytes().get(j) == body.as_bytes().get(i - 1)
                }
                Boundary::Word => !body[..i].ends_with(ident) && !body[j..].starts_with(ident),
                Boundary::Qualified => true,
            };
            if exact {
                found.insert(id);
                if found.len() == self.patterns.len() {
                    break;
                }
            }
        }
        found.len()
    }
}

// Only quoted tokenizer output can enter an FTS expression.
struct Anchors {
    primary: String,
    fallback: Option<String>,
    precise: bool,
    numeric: String,
    quantities: Vec<Quantity>,
}

fn anchors(task: &str) -> Anchors {
    let quantities = Quantity::parse(task);
    let mut constraints = BTreeSet::new();
    let mut phrases = BTreeSet::new();
    let mut words = Vec::new();
    let mixed = task.chars().any(han);
    let tokens = task
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '.'))
        .map(|w| w.trim_matches('.'))
        .filter(|w| !w.is_empty());
    for token in tokens {
        let normalized = terms(token)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if normalized.contains(' ') {
            phrases.insert(format!("\"{normalized}\""));
        }
        let digits = token.bytes().take_while(u8::is_ascii_digit).count();
        if let Ok(n) = token[..digits].parse::<u64>() {
            // An integral decimal in prose can be written as 100., 100.0
            // or 100 in different languages.
            if n > 0
                && let Some(frac) = token[digits..].strip_prefix('.')
                && !frac.is_empty()
                && frac.bytes().all(|b| b == b'0')
            {
                constraints.insert(format!("\"{n}\""));
            }
            // The numeric channel already covers split and joined units.
            continue;
        }
        if !normalized.is_empty() {
            words.push(normalized);
        }
    }
    // Latin identifiers inside unsegmented prose often describe variables
    // used together. For prose in English use adjacent content words.
    if mixed {
        words.retain(|word| !super::function_word(word));
        words.sort();
        words.dedup();
    }
    if mixed && words.len() > 1 {
        constraints.insert(format!("(\"{}\")", words.join("\" AND \"")));
    } else if !mixed {
        for pair in words.windows(2) {
            if pair.iter().all(|w| w.len() > 1 && !super::function_word(w)) {
                phrases.insert(format!("\"{} {}\"", pair[0], pair[1]));
            }
        }
    }
    let precise = !constraints.is_empty() || !quantities.is_empty();
    let expression = |set: BTreeSet<String>| {
        if set.is_empty() {
            String::new()
        } else {
            format!(
                "body : ({})",
                set.into_iter().collect::<Vec<_>>().join(" OR ")
            )
        }
    };
    let fallback = ((mixed && words.len() > 1 || !quantities.is_empty()) && !phrases.is_empty())
        .then(|| expression(std::mem::take(&mut phrases)));
    Anchors {
        primary: expression(if precise { constraints } else { phrases }),
        fallback,
        precise,
        numeric: expression(
            quantities
                .iter()
                .copied()
                .flat_map(Quantity::expressions)
                .collect(),
        ),
        quantities,
    }
}

pub(super) struct Passages {
    pub(super) precise: bool,
    pub(super) quantity_chunks: Vec<super::quantity::Passage>,
}

impl CodeIndex<'_> {
    pub(super) fn passages(
        &self,
        task: &str,
        query: &str,
        scores: &mut Scores,
    ) -> Result<Passages> {
        // Do not fetch passage bodies for the top-k sorter unless we need
        // to verify literals, qualified access or byte-limit context.
        let literals = Clues::new(task, self.modules)?;
        let Anchors {
            primary: anchor,
            fallback,
            mut precise,
            numeric,
            quantities,
        } = anchors(task);
        let context = if !quantities.is_empty() {
            terms(task)
                .split_whitespace()
                .filter(|word| {
                    word.len() > 1
                        && !super::function_word(word)
                        && word.bytes().all(|b| b.is_ascii_alphabetic())
                })
                .map(|w| w.trim_end_matches('s').to_owned())
                .collect::<BTreeSet<_>>()
        } else {
            BTreeSet::new()
        };
        let lookup = self.document_lookup()?;
        let mut timer = crate::IndexTimer::start();
        let mut quantity_chunks = Vec::new();
        for (q, is_number, is_anchor) in [
            (query, false, false),
            (numeric.as_str(), true, true),
            (anchor.as_str(), false, true),
        ] {
            let fallback = (is_anchor && !is_number && quantity_chunks.is_empty())
                .then_some(fallback.as_deref())
                .flatten();
            if q.is_empty() && fallback.is_none() {
                continue;
            }
            let mut rank = 0;
            let with_body = literals.matcher.is_some() || is_number;
            let mut rows = if q.is_empty() {
                Vec::new()
            } else {
                self.passage_rows(lookup, q, with_body)?
            };
            if is_number {
                // FTS drops arithmetic operators. Never award a phrase vote
                // for addition, a longer product, or a quoted example.
                quantity_chunks = self.quantity_passages(&mut rows, &quantities)?;
            } else if rows.is_empty()
                && let Some(phrase) = fallback
            {
                // A compound name alone does not corroborate the whole
                // conjunction or any quantity attached to it.
                precise = false;
                rows = self.passage_rows(lookup, phrase, with_body)?;
            }
            timer.lap(
                if !is_anchor {
                    "passages.main"
                } else {
                    "passages.anchor"
                },
                rows.len(),
            );
            for row in rows {
                let id = row.symbol;
                let c = scores.entry(id).or_default();
                if c.literal < literals.patterns.len() {
                    let matched = literals.support(row.body.as_deref().unwrap_or(""));
                    if matched > c.literal {
                        c.literal = matched;
                        c.lexical_chunk = Some(row.chunk);
                    }
                }
                // Prefer a verified quantity with independent lexical support.
                if is_number && !context.is_empty() && c.literal < 2 {
                    let text = terms(row.body.as_deref().unwrap_or(""));
                    let words = text
                        .split_whitespace()
                        .map(|w| w.trim_end_matches('s'))
                        .collect::<BTreeSet<_>>();
                    if context
                        .iter()
                        .filter(|w| words.contains(w.as_str()))
                        .take(2)
                        .count()
                        == 2
                    {
                        c.literal = 2;
                        c.lexical_chunk = Some(row.chunk);
                    }
                }
                // One vote per definition, including definitions outside the
                // whole-symbol shortlist. Prefer the more specific preview.
                let route = if !is_anchor {
                    &mut c.passage
                } else {
                    &mut c.anchor_rank
                };
                if route.is_none() {
                    rank += 1;
                    *route = Some(rank);
                    if c.literal == 0 {
                        c.lexical_chunk = Some(row.chunk);
                    }
                }
            }
            timer.lap("passages.evidence", rank);
        }
        Ok(Passages {
            precise,
            quantity_chunks,
        })
    }

    // Search a named file even when all its definitions are outside the
    // global BM25 shortlist. Unqualified basenames must be unambiguous.
    fn named_files(&self, query: &Query<'_>, scores: &mut Scores) -> Result<bool> {
        let files = &query.source.files;
        if files.is_empty() {
            return Ok(false);
        }
        // Resolve all basenames in one pass. Qualified paths use the
        // unique (project,path) index without scanning the project.
        let mut unique = HashMap::new();
        if files.keys().any(|p| !p.contains('/')) {
            let mut stmt = self
                .db
                .prepare_cached("SELECT path FROM code_file WHERE project=?")?;
            let mut rows = stmt.query([self.project])?;
            while let Some(row) = rows.next()? {
                let path = row.get_ref(0)?.as_str()?;
                let base = path.rsplit('/').next().unwrap();
                if let Some((key, _)) = files.get_key_value(base) {
                    unique
                        .entry(key)
                        .and_modify(|entry| *entry = None)
                        .or_insert_with(|| Some(path.to_owned()));
                }
            }
        }
        let mut named = false;
        let mut lookup = self.db.prepare_cached(
            "SELECT s.id FROM code_file f JOIN code_symbol s ON s.file=f.id
             WHERE f.project=? AND f.path=?",
        )?;
        for (name, &direct) in files {
            let path = if name.contains('/') {
                name
            } else if let Some(Some(path)) = unique.get(name) {
                path
            } else {
                continue;
            };
            let mut rows = lookup.query(params![self.project, path])?;
            while let Some(r) = rows.next()? {
                let id = r.get::<_, i64>(0)?;
                if direct {
                    named = true;
                    scores.entry(id).or_default().named = true;
                } else if let Some(c) = scores.get_mut(&id) {
                    c.focus = c.focus.max(0.5);
                }
            }
        }
        Ok(named)
    }

    pub(super) fn fuse(
        &self,
        query: &Query<'_>,
        scores: &mut Scores,
        ranks: &HashMap<i64, usize>,
        precise: bool,
        fusion: &mut super::fusion::Fusion,
        limit: usize,
    ) -> Result<HashSet<i64>> {
        let mut timer = crate::IndexTimer::start();
        let weight = if precise {
            let df = scores.values().filter(|c| c.anchor_rank.is_some()).count();
            constraint_weight(scores.len(), df)
        } else {
            1.
        };
        if self.named_files(query, scores)? {
            fusion.disable();
        }
        timer.lap("fusion.names", scores.len());
        // Re-rank the phrase shortlist by semantic relevance within that set.
        // In particular a numeric constant may be common across unrelated APIs.
        let mut anchored = scores
            .iter()
            .filter_map(|(&id, c)| Some((id, c.anchor_rank?, c.similarity?)))
            .collect::<Vec<_>>();
        anchored.sort_by(|a, b| b.2.total_cmp(&a.2).then(a.1.cmp(&b.1)));
        let local = anchored
            .into_iter()
            .enumerate()
            .map(|(i, (id, _, _))| (id, i + 1))
            .collect::<HashMap<_, _>>();
        // Pool the best evidence in each channel across definitions. Files
        // with many near-identical definitions get no extra votes.
        // Pending-phrase retention is an optimisation; a lookup failure
        // must degrade to plain fusion, never fail the whole search.
        let pending = fusion
            .pending_phrases(self.db, scores, limit)
            .unwrap_or_default();
        let mut shortlist = HashMap::new();
        let source = &query.source;
        let reranker = (!scores
            .values()
            .any(|c| c.exact || c.named || !c.references.is_empty()))
        .then(|| super::rerank::Reranker::new(scores, fusion.coverage()));
        for (&id, c) in scores.iter_mut() {
            let evidence = [
                c.lexical.map_or(0., rr) * 0.8,
                c.passage.map_or(0., rr) * 0.20,
                weight
                    * (c.anchor_rank.map_or(0., rr) * 0.55
                        + fusion.phrase_vote(c, local.get(&id).copied(), pending.contains(&id))),
                ranks.get(&id).map_or(0., |&r| fusion.vote(1.5, r)),
                c.gloss.map_or(0., rr),
            ];
            let [symbol, passage, anchor, dense, gloss] = evidence;
            let lexical = symbol + passage;
            c.score = c.boost * 2.5
                + (1. + c.literal as f32).log2()
                + c.focus
                + c.purpose
                + c.identifier_score
                + if c.site { 0.8 } else { 0. }
                + anchor
                + dense
                + gloss
                + reranker
                    .as_ref()
                    .map_or(lexical, |ranker| ranker.score(c, lexical));
            if c.exact || c.score >= 0.08 || c.named {
                shortlist.insert(id, evidence);
            }
        }
        // Visit the unique shortlist first. A project-first plan can probe
        // every (file, candidate) pair even for a tiny list of identifiers.
        timer.lap("fusion.evidence", shortlist.len());
        let ids = serde_json::to_string(&shortlist.keys().collect::<Vec<_>>())?;
        let mut stmt = self.db.prepare(
            "SELECT s.id,f.id,f.path,s.is_test FROM json_each(?1) a
             CROSS JOIN code_symbol s ON s.id=a.value
             CROSS JOIN code_file f ON f.id=s.file WHERE f.project=?2",
        )?;
        let mut files = HashMap::<i64, [f32; 5]>::new();
        let mut members = Vec::new();
        let language = query.language;
        let mut rows = stmt.query(params![ids, self.project])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let file: i64 = row.get(1)?;
            let path = row.get_ref(2)?.as_str()?;
            if language.is_some_and(|l| Some(l) == super::language::Language::of(path.as_ref()))
                && !scores[&id].exact
            {
                scores.get_mut(&id).unwrap().score *= 1.5;
            }
            let is_test = row.get::<_, bool>(3)?;
            let candidate = scores.get_mut(&id).unwrap();
            candidate.test = is_test || super::source::test_path(path);
            let evidence = shortlist[&id];
            let pool = files.entry(file).or_default();
            for (best, value) in pool.iter_mut().zip(evidence) {
                *best = best.max(value);
            }
            members.push((
                id,
                file,
                source.preferred(path, is_test),
                source.matches_heading(path),
            ));
        }
        timer.lap("fusion.members", members.len());
        for (id, file, preferred, heading) in members {
            let c = scores.get_mut(&id).unwrap();
            c.file = Some(file);
            if c.named {
                c.score += 1.75;
            }
            c.score += 0.08 * files[&file].iter().sum::<f32>();
            if !c.named && c.references.is_empty() {
                // Count a matching heading once, at most as strongly as
                // the best retrieval channel for this file.
                if heading && !c.exact {
                    c.score += files[&file].iter().copied().fold(0., f32::max);
                }
                if !preferred {
                    c.score *= role_weight(&shortlist[&id]);
                }
            }
            // The role prior resolves competing matches without shrinking
            // the exact-identifier margin, even in generated-only trees.
            if c.exact {
                c.score += 10.;
            }
        }
        Ok(pending)
    }
}

// A test-heavy shortlist can crowd out the behavior under test.
// Keep the winner, drawing a few implementations from the same bounded pool.
pub(super) fn balance_tests(ranked: &mut [(f32, i64)], scores: &Scores, limit: usize) {
    let width = ranked.len().min(limit * 4);
    let pool = &mut ranked[..width];
    let mut sources = 0;
    let implementation = |id: i64| scores[&id].file.is_some() && !scores[&id].test;
    for i in 0..pool.len().min(limit).min(6) {
        if implementation(pool[i].1) {
            sources += 1;
        } else if sources < i.div_ceil(2) {
            let Some(offset) = pool[i..].iter().position(|&(_, id)| implementation(id)) else {
                break;
            };
            pool[i..=i + offset].rotate_right(1);
            sources += 1;
        }
    }
}

// Move the best representative of each file ahead of repeat definitions.
// Use the file IDs already fetched by fusion. Only the ordinary result path
// can materialize a hit, after checking its visibility and digest.
pub(super) fn reserve_files(ranked: &mut [(f32, i64)], scores: &Scores, limit: usize) {
    // Reserve room for high-scoring repeat definitions in longer pages.
    // Two related declarations often live in the same source file.
    let slots = limit.div_ceil(2).clamp(3, 10).min(limit);
    if slots < 2 || ranked.len() < 3 {
        return;
    }
    let width = ranked.len().min(limit * 4);
    let pool = &mut ranked[..width];
    let mut seen = Vec::with_capacity(slots);
    let mut next = 0;
    for i in 0..pool.len() {
        // Do not promote low-evidence candidates with no file vote.
        let Some(file) = scores[&pool[i].1].file else {
            if i == 0 {
                return;
            }
            continue;
        };
        if seen.contains(&file) {
            continue;
        }
        seen.push(file);
        pool[next..=i].rotate_right(1);
        next += 1;
        if next == slots {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_clues_vote_once_per_key_and_respect_token_boundaries() -> Result<()> {
        let clues = Clues::new("API `payload` 'payload' obj.value obj.value.key", true)?;
        assert_eq!(clues.support("MY_API API2 甲API payload 'payload\""), 0);
        assert_eq!(
            clues.support("API API 'payload' \"payload\" obj.value.key"),
            4
        );
        assert_eq!(clues.support("API API"), 1);
        Ok(())
    }

    #[test]
    fn main_and_behavior_terms_keep_the_tail_of_a_bounded_request() -> Result<()> {
        let raw = format!("{} tokenization", "filler ".repeat(100));
        let main = super::super::query(&raw);
        assert!(main.contains("\"tokenization\""));
        assert_eq!(
            super::super::query_terms(&terms(&raw)).last(),
            Some("tokenization")
        );
        let long = (0..800).map(|i| format!("r{i} ")).collect::<String>();
        assert!(long.len() < 4096);
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE VIRTUAL TABLE sample USING fts5(body); INSERT INTO sample VALUES ('r799');",
        )?;
        for query in [long.clone(), format!("查找 {long}")] {
            let count: i64 = db.query_row(
                "SELECT count(*) FROM sample WHERE sample MATCH ?",
                [super::super::query(&query)],
                |r| r.get(0),
            )?;
            assert_eq!(count, 1);
            let anchor = anchors(&query).primary;
            let count: i64 = db.query_row(
                "SELECT count(*) FROM sample WHERE sample MATCH ?",
                [anchor],
                |r| r.get(0),
            )?;
            assert_eq!(count, 0);
        }
        Ok(())
    }

    #[test]
    fn repeated_clues_do_not_hide_a_late_independent_match() {
        let task = format!("{} ledger.commit `payment`", "ledger.start ".repeat(30));
        let found = clues(&task, true);
        assert_eq!(found.len(), 3);
        assert!(found.contains("ledger.commit"));
    }

    #[test]
    fn quantity_after_long_prose_is_still_a_constraint() {
        let task = format!("{} limit 128 KiB", "读取 buffer ".repeat(70));
        let Anchors {
            numeric: q,
            precise,
            quantities: bytes,
            ..
        } = anchors(&task);
        assert!(precise && matches!(&bytes[..], [Quantity::Bytes(..)]));
        assert!(q.contains("\"131072\""));
        assert!(q.contains("\"128 1024\""));
    }

    #[test]
    fn numeric_clues_distinguish_a_unit_from_a_version_or_literal() {
        let found = clues("queue.wait 2.5 秒 1.25s 7.5 MiB version 3.8 `0.75`", false);
        assert_eq!(found, BTreeSet::from(["queue.wait", "3.8", "`0.75`"]));
    }

    #[test]
    fn numeric_votes_require_source_arithmetic_even_when_fts_matches() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        std::fs::write(
            root.join("lib.rs"),
            "fn a() { read(48 * 1024); }\nfn b() { read(48 + 1024); }\n\
             fn c() { read(48 * 1024 * 1024); }\nfn d() { log(\"48 * 1024\"); }\n\
             fn e() { retry(2500); }\nfn f() { read(48 << 10); }",
        )?;
        for args in [vec!["init", "-q"], vec!["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        for (task, count) in [("48KiB", 2), ("48 KiB or 2.5 seconds", 3)] {
            let mut scores = Scores::default();
            let result = index.passages(task, "", &mut scores)?;
            assert!(result.precise);
            assert_eq!(result.quantity_chunks.len(), count, "{task}");
            assert_eq!(
                scores.values().filter(|s| s.anchor_rank.is_some()).count(),
                count
            );
        }
        Ok(())
    }

    #[test]
    fn numeric_votes_use_the_enclosing_source_and_fall_back_to_phrases() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        // The delimiter and the apparent match need not be in the same chunk.
        let padding = "documentation only\n".repeat(90);
        std::fs::write(
            root.join("lib.rs"),
            format!(
                "fn commented() {{ /*\n{padding}payload limit 48 * 1024\n*/ read(17); }}\n\
                 fn raw() {{ let s = r#\"\n{padding}payload limit 48 * 1024\n\"#; }}\n\
                 fn real() {{ /*\nold 48 * 1024\n*/\nread(48 << 10); }}\n\
                 fn grouped() {{ if size > (48 << 10) - 1 {{ abort(); }} }}\n\
                 fn continued() {{ let limit = (48 << 10)\n    - 1; }}\n\
                 fn scaled() {{ let limit = factor *\n    (48 << 10); }}\n\
                 fn last() {{ let s = r#\"\nexample\n\"#; read(48 * 1024); }}\n\
                 fn grouped_product() {{ read(48 * 1_024); }}\n\
                 fn grouped_factor() {{ read(3 * 1_048_576); }}\n\
                 fn grouped_repeat() {{ read(3 * 1_024 * 1_024); }}\n\
                 fn archive() {{ Duration::from_secs(2_500); }}\n\
                 fn retry_backoff() {{ schedule(DEFAULT_DELAY); }}\n"
            ),
        )?;
        std::fs::write(
            root.join("message.py"),
            "def write():\n    doc = \"\"\"\npayload limit 48 * 1024\n\"\"\"\n    read(11)\n\ndef reduced():\n    return 49152 // 2\n",
        )?;
        std::fs::write(
            root.join("wait.go"),
            "package delay\nfunc wait() { sleep(2_500 * time.Second) }\n\
             func doc() { text := `\npayload limit 48 * 1024\n` }\n",
        )?;
        for args in [vec!["init", "-q"], vec!["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        for (task, count) in [
            ("48KiB", 3),
            ("3 MiB", 2),
            ("archive timeout 2500 seconds", 2),
        ] {
            let mut scores = Scores::default();
            let result = index.passages(task, "", &mut scores)?;
            assert_eq!(result.quantity_chunks.len(), count, "{task}");
            assert!(result.precise);
        }
        let mut scores = Scores::default();
        let result = index.passages("find retry backoff after 3 seconds", "", &mut scores)?;
        assert!(!result.precise && result.quantity_chunks.is_empty());
        let id: i64 = db.query_row(
            "SELECT id FROM code_symbol WHERE name='retry_backoff'",
            [],
            |r| r.get(0),
        )?;
        assert!(scores.get(&id).is_some_and(|c| c.anchor_rank.is_some()));
        Ok(())
    }

    #[test]
    fn anchors_keep_identifiers_regardless_of_dedup_order() -> Result<()> {
        let task = (0..300).map(|i| format!("key_{i} ")).collect::<String>() + "zzLastIdentifier";
        let q = anchors(&task).primary;
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE VIRTUAL TABLE sample USING fts5(body);
            INSERT INTO sample VALUES ('zz last identifier');",
        )?;
        let count: i64 = db.query_row(
            "SELECT count(*) FROM sample WHERE sample MATCH ?",
            [q],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1);
        Ok(())
    }

    #[test]
    fn short_content_pairs_and_grammatical_terms_use_the_same_lexical_filter() {
        let q = anchors("which API key should expire").primary;
        assert!(q.contains("\"api key\""), "{q}");
        assert!(!q.contains("which"));
    }

    #[test]
    fn mixed_phrase_recovers_only_when_conjunction_misses() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        std::fs::write(
            root.join("lib.rs"),
            "fn read_packet() { retry_queue(); }\nfn flush_cache() { retry_queue(); }",
        )?;
        for args in [vec!["init", "-q"], vec!["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        let mut scores = Scores::default();
        assert!(
            !index
                .passages("查找 retryQueue 和 missingModule", "", &mut scores)?
                .precise
        );
        assert_eq!(
            scores.values().filter(|s| s.anchor_rank.is_some()).count(),
            2
        );
        scores.clear();
        assert!(
            index
                .passages("查找 retryQueue 和 readPacket", "", &mut scores)?
                .precise
        );
        assert_eq!(scores.len(), 1);
        Ok(())
    }

    #[test]
    fn mixed_identifier_conjunction_has_no_five_word_cliff() {
        let Anchors {
            primary: q,
            precise,
            ..
        } = anchors("追踪 queue sender packet stream target client");
        assert!(precise, "{q}");
        assert_eq!(q.matches(" AND ").count(), 5);
    }

    #[test]
    fn constraint_rarity_is_relative_to_the_retrieved_pool() {
        assert_eq!(constraint_weight(0, 0), 1.);
        assert_eq!(constraint_weight(1, 1), 1.);
        assert_eq!(constraint_weight(64, 64), 1.);
        assert_eq!(constraint_weight(64, 1), 2.);
        assert_eq!(constraint_weight(64, 8), 1.5);
        for n in [16, 64, 1024] {
            for count in 1..n {
                assert!(constraint_weight(n, count) > constraint_weight(n, count + 1));
            }
        }
        assert!(constraint_weight(64, 32) < constraint_weight(256, 32));
    }

    #[test]
    fn path_evidence_uses_positive_requests_and_unique_names() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_file(id INTEGER PRIMARY KEY, project, path);
             CREATE TABLE code_symbol(id INTEGER PRIMARY KEY, file);
             INSERT INTO code_file VALUES (1,'repo','src/api.rs'), (2,'repo','gen/api.rs'),
               (3,'repo','src/view.rs'), (4,'repo','a.rs'), (5,'repo','b.rs'),
               (6,'repo','src/账单.rs');
             INSERT INTO code_symbol SELECT id,id FROM code_file;",
        )?;
        let index = CodeIndex::new(&db, "repo");
        let nominated = |task: &str| -> Result<Vec<i64>> {
            let mut scores = Scores::new();
            index.named_files(&Query::parse(task), &mut scores)?;
            let mut ids: Vec<_> = scores.keys().copied().collect();
            ids.sort();
            Ok(ids)
        };
        for task in [
            "src/api.rs without gen/api.rs",
            "不要 `gen/api.rs`，只看 `src/api.rs`",
            "./src/api.rs [link](gen/api.rs)",
            "src/api.rs\n\n> gen/api.rs",
            "src/api.rs\n\n~~~\ngen/api.rs\n~~~",
            "src/api.rs `open(\"gen/api.rs\")`",
            "src/api.rs `api.rs`",
        ] {
            assert_eq!(nominated(task)?, [1], "{task}");
        }
        assert_eq!(nominated("view.rs")?, [3]);
        assert_eq!(nominated("查看 `src/账单.rs`")?, [6]);
        assert_eq!(
            nominated("src/api.rs gen/api.rs view.rs a.rs b.rs")?,
            [1, 2, 3, 4, 5]
        );
        Ok(())
    }

    #[test]
    fn dense_and_gloss_can_each_nominate_a_file_without_lexical_hits() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_file(id INTEGER PRIMARY KEY, project, path);
             CREATE TABLE code_symbol(id INTEGER PRIMARY KEY, file, is_test);
             INSERT INTO code_file VALUES (1,'repo','src/a.rs'), (2,'repo','src/b.rs');
             INSERT INTO code_symbol VALUES (1,1,0), (2,2,0);",
        )?;
        let mut scores = Scores::new();
        // A flat neighbourhood leaves only the dense rank vote.
        scores.entry(1).or_default().similarity = Some(0.5);
        scores.entry(2).or_default().gloss = Some(1);
        let mut fusion = crate::search::fusion::Fusion::new(1., false);
        CodeIndex::new(&db, "repo").fuse(
            &Query::parse("find records"),
            &mut scores,
            &HashMap::from([(1, 1)]),
            false,
            &mut fusion,
            2,
        )?;
        assert_eq!(scores[&1].file, Some(1));
        assert_eq!(scores[&2].file, Some(2));
        assert!(scores[&1].score > scores[&2].score);
        Ok(())
    }

    #[test]
    fn role_prior_follows_channel_diversity_and_is_scale_invariant() {
        let single = role_weight(&[1., 0.]);
        assert_eq!(role_weight(&[]), single);
        assert_eq!(role_weight(&[0., 2.]), single);
        let pair = role_weight(&[1., 1.]);
        assert!(single < role_weight(&[1., 0.1]));
        assert!(role_weight(&[1., 0.1]) < pair && pair < 1.);
        assert_eq!(pair, role_weight(&[0.5, 0., 0.5]));
    }

    #[test]
    fn incidental_assertions_do_not_override_identical_retrieval_evidence() -> Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(
            "CREATE TABLE code_file(id INTEGER PRIMARY KEY, project, path);
             CREATE TABLE code_symbol(id INTEGER PRIMARY KEY, file, is_test);
             INSERT INTO code_file VALUES (1,'repo','src/a.rs');
             INSERT INTO code_symbol VALUES (1,1,0), (2,1,1);",
        )?;
        let score = |task: &str| -> Result<_> {
            let mut scores = Scores::new();
            for id in [1, 2] {
                scores.entry(id).or_default().lexical = Some(1);
            }
            CodeIndex::new(&db, "repo").fuse(
                &Query::parse(task),
                &mut scores,
                &HashMap::new(),
                false,
                &mut super::super::fusion::Fusion::new(0., false),
                2,
            )?;
            Ok((scores[&1].score, scores[&2].score))
        };
        let plain = score("Verify a request token")?;
        assert_eq!(
            plain,
            score("Verify a request token. The API asserts validity.")?
        );
        assert_eq!(plain, score("Verify `test` and `asserts`")?);
        assert_eq!(
            plain,
            score("Verify a request token.\n\n> Which test asserts validity?")?
        );
        assert!(score("Which test verifies a request token?")?.1 > plain.1);
        Ok(())
    }

    #[test]
    fn test_heavy_pages_keep_the_first_hit_and_pair_implementation() {
        let mut scores = Scores::new();
        let mut ranked = Vec::new();
        for id in 0..9 {
            let c = scores.entry(id).or_default();
            c.file = Some(id);
            c.test = id < 6;
            ranked.push((1., id));
        }
        balance_tests(&mut ranked, &scores, 8);
        assert_eq!(
            ranked.iter().map(|p| p.1).collect::<Vec<_>>(),
            [0, 6, 1, 7, 2, 8, 3, 4, 5]
        );
    }

    #[test]
    fn page_keeps_related_symbols_after_diverse_prefix() {
        let mut scores = Scores::new();
        let mut ranked = Vec::new();
        for (id, file) in [1, 1, 1, 2, 3, 4, 5, 6, 7, 8].into_iter().enumerate() {
            scores.entry(id as i64).or_default().file = Some(file);
            ranked.push((1., id as i64));
        }
        reserve_files(&mut ranked, &scores, 8);
        assert_eq!(
            ranked.iter().map(|p| p.1).collect::<Vec<_>>(),
            [0, 3, 4, 5, 1, 2, 6, 7, 8, 9]
        );
    }

    #[test]
    fn distinct_files_share_a_bounded_window_then_repeats_keep_rank() {
        let mut scores = Scores::new();
        let mut ranked = Vec::new();
        for (id, file) in [1, 1, 1, 2, 2, 3, 4].into_iter().enumerate() {
            scores.entry(id as i64).or_default().file = Some(file);
            ranked.push((1., id as i64));
        }
        reserve_files(&mut ranked, &scores, 3);
        assert_eq!(
            ranked.iter().map(|p| p.1).collect::<Vec<_>>(),
            [0, 3, 5, 1, 2, 4, 6]
        );
    }
}
