//! Fuse independent evidence at the definition and file levels. No new index:
//! both FTS tables and chunk embeddings are maintained by the same refresh.
use super::{CodeIndex, Scores, han, terms};
use anyhow::Result;
use rusqlite::params;
use std::collections::{BTreeSet, HashMap};

fn rr(rank: usize) -> f32 {
    10. / (9. + rank as f32)
}

// Some test descriptions describe the assertion rather than naming a test.
// An assertion in a reproducer alone is not a request for a test.
pub(super) fn describes_test(task: &str) -> bool {
    let intro = task
        .trim_start()
        .lines()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !intro
        .split(|c: char| !c.is_alphabetic())
        .any(|s| matches!(s, "verify" | "verifies" | "validate" | "validates"))
    {
        return false;
    }
    task.split(|c: char| !c.is_alphabetic())
        .any(|s| s.eq_ignore_ascii_case("asserts") || s.eq_ignore_ascii_case("assertions"))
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
            && (s.contains('.')
                || (modules && s.bytes().all(|b| b.is_ascii_uppercase() || b == b'_'))
                || matches!(s.as_bytes()[0], b'\'' | b'"' | b'`')
                    && s.as_bytes().first() == s.as_bytes().last())
    })
    .take(8)
    .collect()
}

fn matches_clue(body: &str, clue: &str) -> bool {
    if let Some(quote) = clue
        .chars()
        .next()
        .filter(|c| matches!(c, '\'' | '"' | '`'))
    {
        let key = clue.trim_matches(quote);
        return !key.is_empty()
            && body.match_indices(key).any(|(i, _)| {
                i > 0
                    && matches!(body.as_bytes()[i - 1], b'\'' | b'"' | b'`')
                    && body.as_bytes().get(i + key.len()) == body.as_bytes().get(i - 1)
            });
    }
    if !clue.contains('.') {
        return body
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == clue);
    }
    body.contains(clue)
}

// Only quoted tokenizer output can enter an FTS expression.
fn anchors(task: &str) -> (String, bool, bool) {
    let mut byte_limit = false;
    let mut constraints = BTreeSet::new();
    let mut phrases = BTreeSet::new();
    let mut words = Vec::new();
    let mixed = task.chars().any(han);
    let mut tokens = task
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '.'))
        .map(|w| w.trim_matches('.'))
        .filter(|w| !w.is_empty())
        .take(48)
        .peekable();
    while let Some(token) = tokens.next() {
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
            // Translators commonly split a quantity from its unit.
            let suffix = if digits == token.len() {
                tokens.peek().copied().unwrap_or("")
            } else {
                &token[digits..]
            };
            let power = match suffix.to_ascii_lowercase().as_str() {
                "kb" | "kib" => 1,
                "mb" | "mib" => 2,
                "gb" | "gib" => 3,
                _ => continue,
            };
            if digits == token.len() {
                tokens.next();
            }
            if let Some(bytes) = n.checked_mul(1024u64.pow(power)) {
                byte_limit = true;
                constraints.insert(format!("\"{bytes}\""));
                constraints.insert(format!("\"{n}{}\"", " 1024".repeat(power as usize)));
            }
        }
        if !normalized.is_empty() {
            words.push(normalized);
        }
    }
    // Latin identifiers inside unsegmented prose often describe variables
    // used together. For prose in English use adjacent content words.
    if mixed {
        words.sort();
        words.dedup();
    }
    if mixed && (2..=5).contains(&words.len()) {
        constraints.insert(format!("(\"{}\")", words.join("\" AND \"")));
    } else if !mixed {
        for pair in words.windows(2) {
            if pair.iter().all(|w| {
                w.len() >= 4
                    && !matches!(
                        w.as_str(),
                        "when"
                            | "where"
                            | "this"
                            | "that"
                            | "with"
                            | "from"
                            | "what"
                            | "which"
                            | "does"
                            | "have"
                            | "into"
                    )
            }) {
                phrases.insert(format!("\"{} {}\"", pair[0], pair[1]));
            }
        }
    }
    let precise = !constraints.is_empty();
    if precise {
        phrases = constraints;
    }
    if phrases.is_empty() {
        return (String::new(), false, false);
    }
    (
        format!(
            "body : ({})",
            phrases
                .into_iter()
                .take(24)
                .collect::<Vec<_>>()
                .join(" OR ")
        ),
        precise,
        byte_limit,
    )
}

impl CodeIndex<'_> {
    pub(super) fn passages(&self, task: &str, query: &str, scores: &mut Scores) -> Result<bool> {
        // Do not fetch passage bodies for the top-k sorter unless we need
        // to verify literals, qualified access or byte-limit context.
        let literals = clues(task, self.modules);
        let (anchor, precise, byte_limit) = anchors(task);
        let context = if byte_limit {
            terms(task)
                .split_whitespace()
                .filter(|word| word.len() >= 4 && word.bytes().all(|b| b.is_ascii_alphabetic()))
                .map(|w| w.trim_end_matches('s').to_owned())
                .take(16)
                .collect::<BTreeSet<_>>()
        } else {
            BTreeSet::new()
        };
        let lookup = self.document_lookup()?;
        let with_body = !literals.is_empty() || !context.is_empty();
        for q in [query, anchor.as_str()] {
            if q.is_empty() {
                continue;
            }
            let mut rank = 0;
            for row in self.passage_rows(lookup, q, with_body)? {
                let id = row.symbol;
                let c = scores.entry(id).or_default();
                if !literals.is_empty() && c.literal < 2 {
                    let body = row.body.as_deref().unwrap_or("");
                    let matched = literals
                        .iter()
                        .filter(|s| matches_clue(body, s))
                        .take(2)
                        .count();
                    if matched > c.literal {
                        c.literal = matched;
                        c.lexical_chunk = Some(row.chunk);
                    }
                }
                // The same byte limit may occur across unrelated languages.
                // Prefer a passage containing multiple distinct query terms too.
                if q == anchor && !context.is_empty() && c.literal < 2 {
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
                let route = if q == query {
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
        }
        Ok(precise)
    }

    // Search a named file even when all its definitions are outside the
    // global BM25 shortlist. Unqualified basenames must be unambiguous.
    fn named_files(&self, task: &str, scores: &mut Scores) -> Result<()> {
        let mut lookup = self.db.prepare_cached(
            "SELECT id FROM code_symbol WHERE file=(
                SELECT min(id) FROM code_file WHERE project=?1 AND
                    (path=?2 OR (instr(?2,'/')=0 AND substr(path,-length(?2)-1)='/'||?2))
                HAVING count(*)=1)",
        )?;
        let heading = super::focus::Focus::split(task).map(|(title, _)| title);
        for path in task
            .split(|c: char| han(c) || !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/'))
            .map(|s| s.trim_start_matches("./").trim_end_matches('.'))
            .filter(|s| crate::parse::supports(std::path::Path::new(s)))
            .take(4)
        {
            // Paths buried in a patch or traceback support existing evidence.
            // They must not nominate every definition or disable file diversity.
            let incidental = heading.is_some_and(|title| !title.contains(path));
            let mut rows = lookup.query(params![self.project, path])?;
            while let Some(r) = rows.next()? {
                let id = r.get::<_, i64>(0)?;
                if !incidental {
                    scores.entry(id).or_default().named = true;
                } else if let Some(c) = scores.get_mut(&id) {
                    c.focus = c.focus.max(0.5);
                }
            }
        }
        Ok(())
    }

    pub(super) fn fuse(
        &self,
        task: &str,
        scores: &mut Scores,
        ranks: &HashMap<i64, usize>,
        precise: bool,
        confidence: f32,
    ) -> Result<()> {
        self.named_files(task, scores)?;
        // Re-rank the phrase shortlist by semantic relevance within that set.
        // In particular a numeric constant may be common across unrelated APIs.
        // Reserve more weight for selective byte limits and identifier
        // conjunctions. Broad phrases are only supporting evidence.
        let weight = if precise && scores.values().filter(|c| c.anchor_rank.is_some()).count() <= 32
        {
            2.0
        } else {
            1.0
        };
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
        let mut shortlist = HashMap::new();
        let source = super::source::SourcePreference::new(task);
        for (&id, c) in scores.iter_mut() {
            let evidence = [
                c.lexical.map_or(0., rr) * 0.8,
                c.passage.map_or(0., rr) * 0.20,
                weight
                    * (c.anchor_rank.map_or(0., rr) * 0.55
                        + local.get(&id).map_or(0., |&r| 0.45 * confidence * rr(r))),
                ranks.get(&id).map_or(0., |&r| 1.5 * confidence * rr(r)),
            ];
            c.score = if c.exact { 10. } else { 0. }
                + c.boost * 2.5
                + 0.85 * c.literal as f32
                + c.focus
                + c.purpose
                + c.identifier_score
                + if c.site { 0.8 } else { 0. }
                + evidence.iter().sum::<f32>();
            if c.score >= 0.08 || c.named {
                shortlist.insert(id, evidence);
            }
        }
        // Visit the unique shortlist first. A project-first plan can probe
        // every (file, candidate) pair even for a tiny list of identifiers.
        let ids = serde_json::to_string(&shortlist.keys().collect::<Vec<_>>())?;
        let mut stmt = self.db.prepare(
            "SELECT s.id,f.id,f.path,s.name,s.is_test FROM json_each(?1) a
             CROSS JOIN code_symbol s ON s.id=a.value
             CROSS JOIN code_file f ON f.id=s.file WHERE f.project=?2",
        )?;
        let mut files = HashMap::<i64, [f32; 4]>::new();
        let mut members = Vec::new();
        let language = super::language::Language::request(task);
        let testing = describes_test(task)
            && !scores
                .values()
                .any(|c| c.named || c.exact || !c.references.is_empty());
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
            if testing && row.get::<_, bool>(4)? {
                scores.get_mut(&id).unwrap().score *= 1.75;
            }
            let evidence = shortlist[&id];
            let pool = files.entry(file).or_default();
            for (best, value) in pool.iter_mut().zip(evidence) {
                *best = best.max(value);
            }
            members.push((
                id,
                file,
                source.weight(path),
                source.evidence(path, row.get_ref(3)?.as_str()?),
                source.matching_hook(path),
            ));
        }
        let mut leader = None;
        let mut max_bonus = 0.0_f32;
        for (id, file, source_weight, evidence, hook) in members {
            let c = scores.get_mut(&id).unwrap();
            c.file = Some(file);
            if c.named {
                c.score += 1.75;
            }
            c.score += 0.08 * files[&file].iter().sum::<f32>();
            if !c.named && c.references.is_empty() {
                // Retain the exact-name margin even in generated-only projects.
                if c.exact {
                    c.score -= 3. * (1. - source_weight);
                    continue;
                }
                c.score *= source_weight;
                let bonus = evidence * source_weight;
                max_bonus = max_bonus.max(bonus);
                let base = c.score + c.link_score.max(c.route_score);
                if leader.is_none_or(|(best, key, _)| base > best || (base == best && id < key)) {
                    leader = Some((base, id, hook && source_weight >= 1.));
                }
                c.score += bonus;
            }
        }
        // Keep a matching hook that already won on the query body ahead
        // of the component shell. Never promote a lower-ranked hook.
        if let Some((_, id, true)) = leader {
            scores.get_mut(&id).unwrap().score += max_bonus;
        }
        Ok(())
    }
}

// Move the best representative of each file ahead of repeat definitions.
// Use the file IDs already fetched by fusion. Only the ordinary result path
// can materialize a hit, after checking its visibility and digest.
pub(super) fn reserve_files(ranked: &mut [(f32, i64)], scores: &Scores, limit: usize) {
    let slots = limit.min(10);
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
    fn assertions_need_verification_intent() {
        assert!(describes_test(
            "Verify consistency across configurations.\nAsserts that counts match."
        ));
        assert!(!describes_test("Verify an incoming request token."));
        assert!(!describes_test(
            "Fix the import crash.\nThe test asserts that counts match."
        ));
        assert!(!describes_test(
            "Validate user input. Handle an AssertionError."
        ));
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
