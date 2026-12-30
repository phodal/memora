//! Rank files before allocating the compact context budget. A match in a
//! filename and a matching operation in the body need not share a symbol.
use super::{CodeIndex, Query, Results, digest, literal, query_terms, read, terms};
use anyhow::Result;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

const SHALLOW_SYMBOLS: usize = 12;
const CANDIDATE_SYMBOLS: usize = 48;

struct File {
    hit: usize,
    body: u64,
    path: u64,
    leaf: u64,
    window: u64,
}

fn root(word: &str) -> &str {
    if word.len() > 4 && word.ends_with('s') && !word.ends_with("ss") {
        &word[..word.len() - 1]
    } else {
        word
    }
}

struct Vocabulary<'a>(HashMap<&'a str, u64>);

impl Vocabulary<'_> {
    fn mask(&self, text: &str) -> u64 {
        terms(text)
            .split_whitespace()
            .filter_map(|w| self.0.get(root(w)))
            .fold(0, |m, b| m | b)
    }
}

// One vote per term regardless of how many methods or repeated literals
// mention it. Keep the densest local block as a separate signal.
fn scan(src: &str, words: &Vocabulary<'_>) -> (u64, u64) {
    let mut total = 0;
    let mut best = 0u64;
    let mut window = std::collections::VecDeque::new();
    let mut bytes = 0;
    for line in src.lines() {
        if line.len() > 1536 {
            window.clear();
            bytes = 0;
            continue;
        }
        let mask = words.mask(line);
        total |= mask;
        bytes += line.len() + 1;
        window.push_back((mask, line.len() + 1));
        while bytes > 1537 || window.len() > 25 {
            bytes -= window.pop_front().unwrap().1;
        }
        if mask != 0 {
            let union = window.iter().fold(0u64, |m, (v, _)| m | v);
            if union.count_ones() > best.count_ones() {
                best = union;
            }
        }
    }
    (total, best)
}

// Long Han questions can fill a 64-bit mask before any translated term
// appears. Give identifier parts and lexical translations first choice.
pub(super) fn context_terms(normalized: &str) -> impl Iterator<Item = &str> {
    query_terms(normalized)
        .filter(|w| w.is_ascii())
        .chain(query_terms(normalized).filter(|w| !w.is_ascii()))
}

impl CodeIndex<'_> {
    pub(super) fn compact_candidates(&self, raw: &str) -> Result<(Results, String, bool)> {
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
                false,
            ));
        }
        let (mut result, prompt) = self.evidence_search(raw, CANDIDATE_SYMBOLS, true)?;
        if result.literal_only || result.semantic {
            result.hits.truncate(SHALLOW_SYMBOLS);
            return Ok((result, prompt, false));
        }
        let normalized = terms(&prompt);
        let mut words = Vocabulary(HashMap::new());
        for word in context_terms(&normalized).map(root) {
            let n = words.0.len();
            if n == 64 {
                break;
            }
            words.0.entry(word).or_insert(1 << n);
        }
        if words.0.len() < 2 {
            return Ok((result, prompt, false));
        }
        // Preserve a literal compound in the task even when a large file
        // matches more translated words. Only verified source can vote.
        let identifiers: HashSet<_> = task
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|word| super::compound_identifier(word))
            .collect();
        let mut exact = HashSet::new();
        let mut files = Vec::new();
        let mut seen = HashSet::new();
        let mut remaining = 3 * 1024 * 1024;
        for (i, h) in result.hits.iter().enumerate() {
            let path = h.location.path.as_str();
            if crate::navigation::test_file(path)
                || parsed.source.deprioritize(path)
                || !seen.insert(path)
            {
                continue;
            }
            let Some(Some(expected)) = result.checked.get(path) else {
                continue;
            };
            let Some(src) = read(Path::new(self.project), path)? else {
                continue;
            };
            if src.len() > remaining
                || digest(&src) != *expected
                || !crate::navigation::admissible(path, &src)
            {
                continue;
            }
            remaining -= src.len();
            let text = crate::navigation::redact_source(&src);
            if prompt != task
                && !identifiers.is_empty()
                && text
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|token| identifiers.contains(token))
            {
                exact.insert(i);
            }
            let (body, window) = scan(&text, &words);
            let leaf = Path::new(path)
                .file_stem()
                .and_then(|p| p.to_str())
                .unwrap_or_default();
            files.push(File {
                hit: i,
                body,
                window,
                path: words.mask(path),
                leaf: words.mask(leaf),
            });
        }
        let mut weights = [0.; 64];
        for (i, weight) in weights.iter_mut().enumerate().take(words.0.len()) {
            let df = files
                .iter()
                .filter(|f| (f.body | f.path) & (1 << i) != 0)
                .count();
            *weight = 1. + ((files.len() + 1) as f64 / (df + 1) as f64).ln();
        }
        let support = |mut bits: u64| {
            let mut sum = 0.;
            while bits != 0 {
                sum += weights[bits.trailing_zeros() as usize];
                bits &= bits - 1;
            }
            sum
        };
        let mut scores = vec![0.; result.hits.len()];
        // Protect distinct leaders from the shallow symbol page. Leave at
        // least one slot for a file with stronger evidence deeper in the list.
        let pinned: Vec<_> = files
            .iter()
            .take_while(|f| f.hit < SHALLOW_SYMBOLS)
            .take(super::context::TARGET_FILES - 1)
            .map(|f| f.hit)
            .collect();
        for f in files {
            let prior = 1. / (1. + f.hit as f64).sqrt();
            scores[f.hit] = 0.5 * support(f.body | f.path)
                + support(f.window)
                + 1.5 * support(f.leaf)
                + 5. * prior;
        }
        let mut order: Vec<_> = result.hits.drain(..).enumerate().collect();
        order.sort_by(|(i, _), (j, _)| {
            let priority =
                |idx: &usize| pinned.iter().position(|p| p == idx).unwrap_or(pinned.len());
            priority(i)
                .cmp(&priority(j))
                .then_with(|| exact.contains(j).cmp(&exact.contains(i)))
                .then_with(|| scores[*j].total_cmp(&scores[*i]))
        });
        result.hits = order.into_iter().map(|(_, h)| h).collect();
        Ok((result, prompt, true))
    }
}
