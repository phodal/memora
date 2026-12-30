//! Opt-in, working-tree-only navigation. Keep source bytes out of the session.
mod anchor;
mod compact;
mod credentials;
pub use compact::{Budget, Compact, TaskPlan, fingerprint, token_count};
mod supplement;
use crate::{CodeIndex, Results, TrackedTree, digest, read, tree};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::Path,
};
pub(crate) use supplement::text_path;

mod range;

pub struct NavigationOptions {
    pub limit: usize,
    pub budget_bytes: usize,
    pub excerpt_bytes: usize,
    pub semantic: bool,
    pub supplement: bool,
    /// Diagnostic paths never affect ranking. Only currently visible paths are inspected.
    pub inspect: Vec<String>,
}

impl Default for NavigationOptions {
    fn default() -> Self {
        Self {
            limit: 8,
            budget_bytes: 8192,
            excerpt_bytes: 0,
            semantic: true,
            supplement: true,
            inspect: vec![],
        }
    }
}

#[derive(Default, Serialize)]
pub struct Navigation {
    pub entries: Vec<Entry>,
    pub omitted: usize,
    pub semantic: bool,
    pub literal_only: bool,
    pub offline: bool,
    pub stale_count: usize,
    pub scanned_text_files: usize,
    pub text_scan_limited: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Trace>,
}

#[derive(Serialize)]
pub struct Trace {
    path: String,
    stage: &'static str,
    score_rank: Option<usize>,
    best_symbol_rank: Option<usize>,
    candidate_rank: Option<usize>,
    first_pass: Option<usize>,
    delivered: Option<usize>,
}

#[derive(Serialize)]
pub struct Entry {
    pub path: String,
    pub start: usize,
    pub end: usize,
    pub handle: String,
    pub via: String,
    pub outline: Vec<Declaration>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub excerpt: String,
    pub excerpt_truncated: bool,
}

#[derive(Serialize)]
pub struct Declaration {
    pub name: String,
    kind: String,
    start: usize,
    end: usize,
    signature: String,
}

#[derive(Serialize)]
pub struct SourceSlice {
    pub path: String,
    pub start: usize,
    pub end: usize,
    pub offset: usize,
    /// One-based source line containing the first byte of this page.
    pub page_start: usize,
    pub next_offset: Option<usize>,
    pub text: String,
}

#[derive(Default)]
pub struct NavigationSession {
    #[cfg(feature = "local-model")]
    cache: Option<std::sync::Arc<crate::VectorCache>>,
    task_checks: crate::FileChecks,
    layouts: compact::Layouts,
    issued: VecDeque<Locator>,
    contexts: VecDeque<compact::session::Cursor>,
}

struct Locator {
    head: Option<String>,
    handle: String,
    project: String,
    path: String,
    hash: String,
    start: usize,
    end: usize,
}

struct Candidate {
    path: String,
    start: usize,
    end: usize,
    via: String,
    hash: Option<String>,
}

// Preserve the top hit and only its connected component, regardless of rank order.
fn anchor_range(anchor: usize, mut ranges: Vec<(usize, usize)>) -> (usize, usize) {
    ranges.sort_unstable();
    let mut current = ranges[0];
    for (start, end) in ranges.into_iter().skip(1) {
        if start <= current.1.saturating_add(1) {
            current.1 = current.1.max(end);
        } else if current.1 >= anchor {
            break;
        } else {
            current = (start, end);
        }
    }
    current
}

#[test]
fn bridge_connects_out_of_order_hits_without_crossing_gaps() {
    assert_eq!(
        anchor_range(12, vec![(12, 15), (2, 4), (20, 30), (7, 9), (9, 11)]),
        (7, 15)
    );
}

pub(crate) fn visible(project: &str) -> Result<HashSet<String>> {
    let root = Path::new(project);
    ensure!(
        root.is_absolute() && root.canonicalize()? == root,
        "project directory changed"
    );
    Ok(tree::list_visible(root, |p| {
        TrackedTree::supports(p) || supplement::text_path(p)
    })?
    .context("Git project required")?
    .0
    .into_iter()
    .collect())
}

fn section(src: &str, start: usize, end: usize) -> String {
    redact_source(src)
        .lines()
        .skip(start - 1)
        .take(end - start + 1)
        .map(str::to_owned)
        .collect::<Vec<_>>()
        .join("\n")
}

/// Keep source coordinates and surrounding code while hiding only lines that
/// match the repository's secret detector. A sensitive line must not discard
/// the rest of its file from retrieval.
#[derive(Default)]
struct ExpressionState {
    closers: Vec<u8>,
    quote: Option<(u8, bool, bool)>,
    raw_hashes: Option<usize>,
}

fn scan_expression(text: &str, mut state: ExpressionState) -> ExpressionState {
    let bytes = text.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        if let Some(hashes) = state.raw_hashes {
            if bytes[at] == b'"'
                && bytes
                    .get(at + 1..at + 1 + hashes)
                    .is_some_and(|part| part.iter().all(|byte| *byte == b'#'))
            {
                state.raw_hashes = None;
                at += 1 + hashes;
            } else {
                at += 1;
            }
            continue;
        }
        if let Some((quote, triple, escaped)) = state.quote {
            if escaped {
                state.quote = Some((quote, triple, false));
                at += 1;
            } else if bytes[at] == b'\\' {
                state.quote = Some((quote, triple, true));
                at += 1;
            } else if triple && bytes.get(at..at + 3).is_some_and(|part| part == [quote; 3]) {
                state.quote = None;
                at += 3;
            } else if !triple && bytes[at] == quote {
                state.quote = None;
                at += 1;
            } else {
                at += 1;
            }
            continue;
        }

        if bytes[at] == b'r' {
            let mut cursor = at + 1;
            while bytes.get(cursor) == Some(&b'#') {
                cursor += 1;
            }
            if bytes.get(cursor) == Some(&b'"') {
                state.raw_hashes = Some(cursor - at - 1);
                at = cursor + 1;
                continue;
            }
        }

        match bytes[at] {
            quote @ (b'\'' | b'"' | b'`') => {
                let triple =
                    quote != b'`' && bytes.get(at..at + 3).is_some_and(|part| part == [quote; 3]);
                state.quote = Some((quote, triple, false));
                at += if triple { 3 } else { 1 };
            }
            b'(' => {
                state.closers.push(b')');
                at += 1;
            }
            b'[' => {
                state.closers.push(b']');
                at += 1;
            }
            b'{' => {
                state.closers.push(b'}');
                at += 1;
            }
            closer @ (b')' | b']' | b'}') => {
                if state.closers.last() == Some(&closer) {
                    state.closers.pop();
                }
                at += 1;
            }
            b'#' => break,
            b'/' if bytes.get(at + 1) == Some(&b'/') => break,
            _ => at += 1,
        }
    }
    state
}

fn skip_block_comments(value: &str) -> &str {
    let mut rest = value.trim_start();
    loop {
        let Some(after) = rest.strip_prefix("/*") else {
            return rest;
        };
        let Some(end) = after.find("*/") else {
            return "";
        };
        rest = after[end + 2..].trim_start();
    }
}

fn assignment_value(line: &str) -> Option<&str> {
    let lower = line.to_ascii_lowercase();
    for key in memora_storage::CREDENTIAL_KEYS {
        for (offset, _) in lower.match_indices(key) {
            let mut at = offset + key.len();
            while line.as_bytes().get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            if matches!(line.as_bytes().get(at), Some(b'"' | b'\'' | b'`')) {
                at += 1;
                while line.as_bytes().get(at).is_some_and(u8::is_ascii_whitespace) {
                    at += 1;
                }
            }
            if line.as_bytes().get(at) == Some(&b']') {
                at += 1;
                while line.as_bytes().get(at).is_some_and(u8::is_ascii_whitespace) {
                    at += 1;
                }
            }
            match line.as_bytes().get(at) {
                Some(b'=') => return Some(&line[at + 1..]),
                Some(b':') => {
                    let after_colon = &line[at + 1..];
                    let field = after_colon
                        .split([',', ')', '}', ';'])
                        .next()
                        .unwrap_or(after_colon);
                    if let Some(equal) = field.find('=') {
                        return Some(&after_colon[equal + 1..]);
                    }
                    let value = skip_block_comments(after_colon);
                    if value.is_empty()
                        || matches!(
                            value.as_bytes().first(),
                            Some(b'(' | b'[' | b'{' | b'\'' | b'"' | b'`')
                        )
                    {
                        return Some(after_colon);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn pem_begin(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("-----begin ") && lower.contains("private key-----")
}

fn pem_end(line: &str) -> bool {
    line.to_ascii_lowercase().contains("-----end ")
}

/// Heredoc opener (`<<EOF`, `<<-\'EOF\'`, `<<<EOF`) in an assignment value:
/// returns the terminator word. Unknown multi-line syntax must not leak.
/// Index of `needle` outside any quoted span, so string contents that
/// merely look like heredoc/long-bracket syntax are not treated as syntax.
fn find_outside_quotes(value: &str, needle: &str) -> Option<usize> {
    let bytes = value.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut at = 0;
    while at < bytes.len() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if bytes[at] == b'\\' && q != b'`' {
                escaped = true;
            } else if bytes[at] == q {
                quote = None;
            }
            at += 1;
            continue;
        }
        if bytes[at..].starts_with(needle.as_bytes()) {
            return Some(at);
        }
        if matches!(bytes[at], b'\'' | b'"' | b'`') {
            quote = Some(bytes[at]);
        }
        at += 1;
    }
    None
}

fn heredoc_terminator(value: &str) -> Option<String> {
    let at = find_outside_quotes(value, "<<")?;
    let rest = value[at + 2..].trim_start_matches(['<', '-', '~', ' ']);
    let rest = rest.strip_prefix(['\'', '"']).unwrap_or(rest);
    let word: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    (!word.is_empty()).then_some(word)
}

/// A credential expression whose line ends in a continuation operator
/// (backslash splice, string concatenation, fallback) continues on the
/// next line even when every quote on this line is closed.
fn continues_expression(line: &str) -> bool {
    let line = line.trim_end();
    line.ends_with('\\')
        || ["+", "||", "&&", "??", ".", "|"]
            .iter()
            .any(|op| line.ends_with(op))
}

pub(crate) fn redact_source(src: &str) -> String {
    let lines: Vec<_> = src.lines().collect();
    let mut output = Vec::with_capacity(lines.len());
    let mut pem = false;
    let mut continuation: Option<ExpressionState> = None;
    let mut awaiting_value = false;
    let mut heredoc: Option<String> = None;
    let mut long_bracket = false;

    for line in &lines {
        let line = *line;
        let lower = line.to_ascii_lowercase();
        let sensitive = memora_storage::sensitive(line);
        let redact = pem
            || continuation.is_some()
            || awaiting_value
            || heredoc.is_some()
            || long_bracket
            || sensitive
            || assignment_value(line).is_some();
        output.push(if redact { "[redacted]" } else { line });

        if pem {
            pem = !pem_end(line);
            continue;
        }
        if pem_begin(line) {
            pem = true;
            continue;
        }
        if let Some(terminator) = &heredoc {
            if line.trim() == terminator {
                heredoc = None;
            }
            continue;
        }
        if long_bracket {
            long_bracket = !line.contains("]]");
            continue;
        }

        // Value text that may open a multi-line span on this line.
        let value: Option<&str> = if continuation.is_some() || awaiting_value {
            Some(line.trim())
        } else {
            assignment_value(line).map(str::trim)
        };
        // Only a fresh value can open a heredoc/long bracket. Inside an
        // existing quoted continuation these markers are string contents;
        // the enclosing expression state decides where the secret ends.
        if redact
            && continuation.is_none()
            && let Some(value) = value
        {
            if let Some(terminator) = heredoc_terminator(value) {
                heredoc = Some(terminator);
                continuation = None;
                awaiting_value = false;
                continue;
            }
            if find_outside_quotes(value, "[[").is_some() && !value.contains("]]") {
                long_bracket = true;
                continuation = None;
                awaiting_value = false;
                continue;
            }
        }

        let next = if let Some(state) = continuation.take() {
            let state = scan_expression(line, state);
            if let Some(value) = assignment_value(line) {
                awaiting_value = value.trim().is_empty();
            }
            (state.quote.is_some()
                || state.raw_hashes.is_some()
                || !state.closers.is_empty()
                || continues_expression(line))
            .then_some(state)
        } else if awaiting_value {
            awaiting_value = false;
            let value = line.trim();
            if value.is_empty() {
                awaiting_value = true;
                None
            } else {
                let state = scan_expression(value, ExpressionState::default());
                (state.quote.is_some()
                    || state.raw_hashes.is_some()
                    || !state.closers.is_empty()
                    || continues_expression(line))
                .then_some(state)
            }
        } else if let Some(value) = assignment_value(line) {
            let value = value.trim();
            if value.is_empty() {
                awaiting_value = true;
                None
            } else {
                let state = scan_expression(value, ExpressionState::default());
                (state.quote.is_some()
                    || state.raw_hashes.is_some()
                    || !state.closers.is_empty()
                    || continues_expression(line))
                .then_some(state)
            }
        } else if lower.trim_end().ends_with("authorization: bearer") {
            awaiting_value = true;
            None
        } else {
            None
        };
        continuation = next;
    }
    // Fail closed: a credential span that never closes inside this file is
    // syntax we do not understand. Redact the whole file (the old gate)
    // rather than guess where the secret ends.
    if pem || continuation.is_some() || awaiting_value || heredoc.is_some() || long_bracket {
        return vec!["[redacted]"; lines.len()].join("\n");
    }
    output.join("\n")
}

// Literal search and indexed previews can read source before planning.
// Share the Python binding check for files containing quoted keys.
pub(crate) fn safe_mapping(path: &str, src: &str) -> bool {
    if !path.ends_with(".py") || !src.contains(':') {
        return true;
    }
    credentials::safe_mapping(src)
}

pub(crate) fn admissible(path: &str, src: &str) -> bool {
    !memora_storage::sensitive(path)
        && if supplement::text_path(Path::new(path)) {
            !memora_storage::sensitive(src) && supplement::safe_text(src)
        } else {
            // Python has an additional syntax-aware credential gate. Other
            // source files may retain surrounding lines and redact detected
            // secrets when selected source is rendered.
            !path.ends_with(".py") || credentials::safe_python(src)
        }
}

/// Apply the normal code delivery boundary to a caller-reported committed
/// excerpt. Full-file checking keeps secrets that span several lines private.
pub fn historical_source_read_guard(
    project: &str,
) -> Result<impl Fn(&str, &str, usize, &[String]) -> bool> {
    let paths = visible(project)?;
    Ok(
        move |path: &str, source: &str, start: usize, lines: &[String]| {
            paths.contains(path)
                && safe_mapping(path, source)
                && admissible(path, source)
                && redact_source(source)
                    .lines()
                    .skip(start.saturating_sub(1))
                    .take(lines.len())
                    .eq(lines.iter().map(String::as_str))
        },
    )
}

pub(crate) use supplement::test_file;

/// Anonymous test callbacks may have no symbol. Use the same bounded scan as navigation.
pub(crate) fn test_excerpt(
    index: &CodeIndex<'_>,
    query: &str,
) -> Result<Option<crate::ContextExcerpt>> {
    if !supplement::wants_tests(query) {
        return Ok(None);
    }
    let mut paths = visible(index.project)?;
    paths.retain(|path| test_file(path));
    let mut pool = Vec::new();
    supplement::extend(
        index,
        query,
        None,
        &paths,
        &mut pool,
        &mut Navigation::default(),
    )?;
    for (i, candidate) in pool.into_iter().enumerate() {
        let path = candidate.path;
        let Some(src) = read(Path::new(index.project), &path)? else {
            continue;
        };
        if candidate.hash.as_ref() != Some(&digest(&src)) || !admissible(&path, &src) {
            continue;
        }
        return Ok(Some(crate::ContextExcerpt {
            rank: i + 1,
            path,
            name: String::new(),
            start: candidate.start,
            end: candidate.end,
            snippet: section(&src, candidate.start, candidate.end),
            omitted_ranges: Vec::new(),
        }));
    }
    Ok(None)
}

fn verify_head(project: &str, expected: Option<&str>) -> Result<()> {
    ensure!(
        crate::GitRepo::open(project)?.head()?.as_deref() == expected,
        "stale context: HEAD changed"
    );
    Ok(())
}

impl NavigationSession {
    #[cfg(feature = "local-model")]
    pub fn with_cache(mut self, cache: std::sync::Arc<crate::VectorCache>) -> Self {
        self.cache = Some(cache);
        self
    }

    pub fn read(
        &self,
        index: &CodeIndex<'_>,
        handle: &str,
        offset: usize,
        bytes: usize,
    ) -> Result<SourceSlice> {
        ensure!((4..=65536).contains(&bytes), "expected 4..65536 bytes");
        let loc = self
            .issued
            .iter()
            .find(|l| l.handle == handle && l.project == index.project)
            .context("unknown or expired context handle")?;
        ensure!(
            visible(index.project)?.contains(&loc.path),
            "stale context: file no longer visible"
        );
        let src = read(Path::new(index.project), &loc.path)?
            .context("stale context: file unavailable")?;
        ensure!(
            digest(&src) == loc.hash && admissible(&loc.path, &src),
            "stale context: rerun code.context"
        );
        verify_head(index.project, loc.head.as_deref())?;
        let body = section(&src, loc.start, loc.end);
        ensure!(body.is_char_boundary(offset), "invalid source byte offset");
        let next = body.floor_char_boundary((offset + bytes).min(body.len()));
        Ok(SourceSlice {
            path: loc.path.clone(),
            start: loc.start,
            end: loc.end,
            offset,
            page_start: loc.start + body[..offset].matches('\n').count(),
            next_offset: (next < body.len()).then_some(next),
            text: body[offset..next].into(),
        })
    }

    pub fn navigate(
        &mut self,
        index: CodeIndex<'_>,
        query: &str,
        o: NavigationOptions,
    ) -> Result<Navigation> {
        let head = crate::GitRepo::open(index.project)?.head()?;
        self.navigate_at(index, query, o, head.as_deref())
    }

    pub fn navigate_at(
        &mut self,
        index: CodeIndex<'_>,
        query: &str,
        o: NavigationOptions,
        head: Option<&str>,
    ) -> Result<Navigation> {
        ensure!(
            (1..=24).contains(&o.limit) && (512..=65536).contains(&o.budget_bytes),
            "expected limit 1..24 and budget_bytes 512..65536"
        );
        ensure!(
            o.excerpt_bytes <= o.budget_bytes,
            "excerpt_bytes ({}) exceeds budget_bytes ({}). Reduce excerpt_bytes or raise budget_bytes up to 65536.",
            o.excerpt_bytes,
            o.budget_bytes
        );
        ensure!(
            o.inspect.len() <= 32 && o.inspect.iter().all(|p| p.len() <= 512),
            "invalid diagnostic paths"
        );
        let q = query.trim();
        ensure!(
            !q.is_empty() && q.len() <= 4096 && !memora_storage::sensitive(q),
            "invalid or sensitive query"
        );
        #[cfg(feature = "local-model")]
        let index = match &self.cache {
            Some(cache) if index.cache.is_none() => index.with_cache(cache),
            _ => index,
        };
        let mut index = index;
        index.trace_ranks = !o.inspect.is_empty();
        let allowed = visible(index.project)?;
        let result = if allowed.iter().any(|p| TrackedTree::supports(Path::new(p))) {
            let mut results = index.search_bilingual(q, o.limit.max(12), o.semantic)?;
            results.prefer_source(q);
            Some(results)
        } else {
            None
        };
        let mut nav = Navigation {
            entries: vec![],
            omitted: 0,
            semantic: result.as_ref().is_some_and(|r| r.semantic),
            literal_only: result.as_ref().is_none_or(|r| r.literal_only),
            offline: result.as_ref().is_some_and(|r| r.offline),
            stale_count: result.as_ref().map_or(0, |r| r.stale.len()),
            scanned_text_files: 0,
            text_scan_limited: false,
            diagnostics: vec![],
        };
        let mut pool = Vec::<Candidate>::new();
        let mut paths = HashSet::new();
        if let Some(r) = &result {
            for h in &r.hits {
                let path = &h.location.path;
                if !paths.insert(path.clone()) {
                    continue;
                }
                let (start, end) = anchor_range(
                    h.snippet_start,
                    r.hits
                        .iter()
                        .filter(|other| other.location.path == *path)
                        .map(|other| (other.snippet_start, other.snippet_end))
                        .collect(),
                );
                pool.push(Candidate {
                    path: path.clone(),
                    start,
                    end,
                    via: "search".into(),
                    hash: r.checked.get(path).cloned().flatten(),
                });
            }
        }
        if o.supplement {
            supplement::extend(&index, q, result.as_ref(), &allowed, &mut pool, &mut nav)?;
            if !nav.literal_only {
                supplement::expand(&index, q, &allowed, &mut pool, o.limit)?;
            }
        }
        let range_query = crate::dictionary::translate(q, false).prompt(q);
        let mut bodies = vec![];
        let mut pending = vec![];
        let mut rejected = HashMap::new();
        nav.omitted = pool.len();
        for c in &pool {
            if nav.entries.len() >= o.limit {
                break;
            }
            if !allowed.contains(&c.path) || c.start == 0 || c.end < c.start {
                continue;
            }
            let Some(src) = read(Path::new(index.project), &c.path)? else {
                rejected.insert(&c.path, "unavailable");
                continue;
            };
            let hash = digest(&src);
            if c.hash.as_ref().is_some_and(|h| *h != hash) {
                nav.stale_count += 1;
                rejected.insert(&c.path, "stale");
                continue;
            }
            if !admissible(&c.path, &src) {
                rejected.insert(&c.path, "filtered");
                continue;
            }
            let mut outline = if nav.literal_only || supplement::text_path(Path::new(&c.path)) {
                vec![]
            } else {
                index.outline(&c.path, &hash, c.start, c.end)?
            };
            for declaration in &mut outline {
                declaration.signature = redact_source(&declaration.signature);
            }
            let (start, end) = range::assemble(&src, &range_query, c.start, c.end, &outline);
            outline.truncate(6);
            let handle = blake3::hash(&serde_json::to_vec(&(
                index.project,
                head,
                &c.path,
                &hash,
                start,
                end,
            ))?)
            .to_hex()
            .to_string();
            let mut entry = Entry {
                path: c.path.clone(),
                start,
                end,
                handle: handle.clone(),
                via: c.via.clone(),
                outline,
                excerpt: String::new(),
                excerpt_truncated: false,
            };
            // Reserve room for later files before spending spare bytes on declarations.
            let per_file = (o.budget_bytes / o.limit.min(pool.len())).max(384);
            while entry.outline.len() > 1 && serde_json::to_vec(&entry)?.len() > per_file {
                entry.outline.pop();
            }
            nav.entries.push(entry);
            while serde_json::to_vec(&nav)?.len() > o.budget_bytes {
                if nav.entries.last_mut().unwrap().outline.pop().is_none() {
                    nav.entries.pop();
                    rejected.insert(&c.path, "budget");
                    break;
                }
            }
            if rejected.contains_key(&c.path) {
                continue;
            }
            nav.omitted -= 1;
            if o.excerpt_bytes > 0 {
                bodies.push(section(&src, start, end))
            }
            pending.push(Locator {
                head: head.map(str::to_owned),
                handle,
                project: index.project.to_owned(),
                path: c.path.clone(),
                hash,
                start,
                end,
            });
        }
        if !bodies.is_empty() {
            nav.fill(&bodies, o.excerpt_bytes, o.budget_bytes)?;
        }
        if !o.inspect.is_empty() {
            for path in o.inspect {
                let delivered = nav
                    .entries
                    .iter()
                    .position(|e| e.path == path)
                    .map(|n| n + 1);
                let mut trace = index.trace(path, result.as_ref(), &allowed)?;
                trace.candidate_rank = pool
                    .iter()
                    .position(|c| c.path == trace.path)
                    .map(|i| i + 1);
                trace.delivered = delivered;
                if delivered.is_some() {
                    trace.stage = "navigation"
                } else if let Some(reason) = rejected.get(&trace.path) {
                    trace.stage = reason
                } else if trace.candidate_rank.is_some() {
                    trace.stage = "limit"
                }
                nav.diagnostics.push(trace);
            }
        }
        verify_head(index.project, head)?;
        self.issued.extend(pending);
        while self.issued.len() > 256 {
            self.issued.pop_front();
        }
        Ok(nav)
    }
}

fn category(path: &str) -> &'static str {
    if test_file(path) {
        "test"
    } else if tree::text_file(Path::new(path)) || supplement::text_path(Path::new(path)) {
        "document"
    } else {
        "code"
    }
}

impl Navigation {
    fn fill(&mut self, bodies: &[String], mut remaining: usize, budget: usize) -> Result<()> {
        // Allocate short bodies first. Count escaped JSON bytes against the outer cap.
        let mut order = (0..bodies.len()).collect::<Vec<_>>();
        order.sort_by_key(|&i| bodies[i].len());
        for (n, i) in order.into_iter().enumerate() {
            let body = &bodies[i];
            let mut size = (remaining / (bodies.len() - n)).min(body.len());
            loop {
                size = body.floor_char_boundary(size);
                self.entries[i].excerpt = body[..size].into();
                self.entries[i].excerpt_truncated = size < body.len();
                let over = serde_json::to_vec(self)?.len().saturating_sub(budget);
                if over == 0 || size == 0 {
                    break;
                }
                size = size.saturating_sub(over);
            }
            remaining -= size;
        }
        Ok(())
    }
}

impl CodeIndex<'_> {
    fn outline(
        &self,
        path: &str,
        hash: &str,
        start: usize,
        end: usize,
    ) -> Result<Vec<Declaration>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT s.qualified,s.kind,s.first_line,s.last_line,s.signature
            FROM code_file f JOIN code_symbol s ON s.file=f.id
            WHERE f.project=?1 AND f.path=?2 AND f.digest=?3
            ORDER BY (s.first_line<=?5 AND s.last_line>=?4) DESC,abs(s.first_line-?4),s.id LIMIT 32",
        )?;
        let rows = stmt.query_map(
            params![self.project, path, hash, start as i64, end as i64],
            |r| {
                let signature: String = r.get(4)?;
                Ok(Declaration {
                    name: r.get(0)?,
                    kind: r.get(1)?,
                    start: r.get::<_, i64>(2)? as usize,
                    end: r.get::<_, i64>(3)? as usize,
                    signature: signature.chars().take(160).collect(),
                })
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn trace(&self, path: String, r: Option<&Results>, allowed: &HashSet<String>) -> Result<Trace> {
        let mut trace = Trace {
            path,
            stage: "not_visible_or_unsupported",
            score_rank: None,
            best_symbol_rank: None,
            candidate_rank: None,
            first_pass: None,
            delivered: None,
        };
        if !allowed.contains(&trace.path) {
            return Ok(trace);
        }
        let Some(r) = r else {
            trace.stage = "text_only";
            return Ok(trace);
        };
        trace.first_pass = r
            .hits
            .iter()
            .position(|h| h.location.path == trace.path)
            .map(|n| n + 1);
        if r.literal_only {
            trace.stage = "literal";
            return Ok(trace);
        }
        let row = self
            .db
            .query_row(
                "SELECT id,digest FROM code_file WHERE project=? AND path=?",
                params![self.project, trace.path],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let Some((file, hash)) = row else {
            trace.stage = "unindexed";
            return Ok(trace);
        };
        if read(Path::new(self.project), &trace.path)?.is_none_or(|src| digest(&src) != hash) {
            trace.stage = "stale";
            return Ok(trace);
        }
        let mut stmt = self
            .db
            .prepare_cached("SELECT id FROM code_symbol WHERE file=?")?;
        let ids = stmt
            .query_map([file], |r| r.get::<_, i64>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        trace.score_rank = r
            .scored_symbols
            .iter()
            .position(|id| ids.contains(id))
            .map(|n| n + 1);
        trace.best_symbol_rank = r
            .ranked_symbols
            .iter()
            .position(|id| ids.contains(id))
            .map(|n| n + 1);
        trace.stage = if ids.is_empty() {
            "no_symbol"
        } else if trace.best_symbol_rank.is_none() {
            "not_ranked"
        } else {
            "ranked_out"
        };
        Ok(trace)
    }
}

#[cfg(test)]
mod admission_tests {
    use super::{admissible, redact_source};

    #[test]
    fn mapping_gate_does_not_reject_unrelated_bindings_or_schema_types() {
        for src in [
            r#"if "password" in opts:
    password = read_value()"#,
            r#"schema = {"password": str}
password = prompt()"#,
            r#"msg = "password"
flag: bool = True"#,
        ] {
            assert!(super::safe_mapping("config.py", src), "{src}");
        }
    }

    #[test]
    fn python_mapping_credentials_require_reference_values() {
        for src in [
            r#"cfg = {"password": "fixture_only"}"#,
            r#"cfg = {"pass" "word": "fixture_only"}"#,
            r#"connect(proxy_password=self.password, cfg={'remote_' 'api_' 'key': 'test'})"#,
            r#"connect(proxy_password=value, options={"password": "fixture_only"})"#,
            r#"cfg = {"options": [{'remote_API_KEY': f"{value}"}]}"#,
            r#"cfg = { 'password' : ("hidden",) }"#,
            r#"cfg = {"fixture" f"{suffix}": "sample"}"#,
        ] {
            assert!(!admissible("client.py", src), "{src}");
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            std::fs::write(root.join("client.py"), src).unwrap();
            assert!(crate::read(&root, "client.py").unwrap().is_none());
        }
        for src in [
            r#"cfg = {"password": self.password, "api_key": config.key}"#,
            r#"cfg = {"password_hint": "fixture_only"}"#,
            r#"cfg = {"password" "_hint": "fixture_only", "password": None}"#,
            r#"cfg = {"fixture" f"{suffix}": config.value}"#,
            r#"cfg = {"password": None}"#,
        ] {
            assert!(admissible("client.py", src), "{src}");
        }
    }

    #[test]
    fn python_keyword_references_are_not_credentials() {
        assert!(admissible(
            "module.py",
            "user, password = url.user, url.password\nconnect(password=password)"
        ));
        assert!(admissible(
            "client.py",
            "connect(proxy_password=self.password, remote_api_key=config.key)"
        ));
        for expr in ["value", "None", "pair[1]", "self.config.key"] {
            let src = format!(
                "def build(value, pair):\n    return connect(password={expr}, api_key=None)"
            );
            assert!(admissible("settings.py", &src), "{expr}");
            assert!(memora_storage::sensitive(&src));
        }
    }

    #[test]
    fn credential_literals_and_unverified_references_stay_private() {
        for src in [
            "user, password = pair.user, 'secret'",
            "password=value",
            "password: str = 'sample'\nconnect(password=password)",
            "api_key: str = 'sample'\nconnect(api_key=api_key)",
            "def send(password: str = 'sample'):\n    connect(password=password)",
            "password, user = 'sample', name\nconnect(password=password)",
            "config.password: str = 'sample'\nconnect(password=config.password)",
            "if (api_key := 'sample'): connect(api_key=api_key)",
            "connect(password='secret')",
            "connect(api_key = 'secret')",
            "connect(password='x' + suffix)",
            "connect(password=data['secret'])",
            "connect(password=key, api_key='secret')",
            "connect(password=value) # password=s",
            "connect(password=value)\nkey = 'ghp_fake'",
            "connect(password=key",
            "msg = 'connect(password=value)'",
            "connect(password=42)",
            "connect(proxy_password='sample')",
            "connect(proxy_password=self.password, remote_api_key='secret')",
            "connect(proxy_password=self.password)\nother_password: str = 'secret'",
            "connect(proxy_password=self.password",
            "connect(proxy_password=self.password) # remote_api_key=sample",
        ] {
            assert!(!admissible("settings.py", src), "{src}");
        }
        assert!(admissible("notes.md", "connect(password=value)"));
        assert_eq!(
            redact_source("fn f() {\npassword=value\n}"),
            "fn f() {\n[redacted]\n}"
        );
        assert!(!admissible("password=value.py", "pass"));
    }

    #[test]
    fn multiline_credentials_and_pem_payloads_are_redacted_as_spans() {
        assert_eq!(
            redact_source("fn connect_remote(password: String) {}"),
            "fn connect_remote(password: String) {}"
        );
        assert_eq!(
            redact_source("fn connect_remote(password: String, retries = 2) {}"),
            "fn connect_remote(password: String, retries = 2) {}"
        );
        let source = concat!(
            "fn connect() {\n",
            "    let password = (\n",
            "        \"first\",\n",
            "        \"second\",\n",
            "    );\n",
            "    safe_call();\n",
            "}\n",
            "-----BEGIN PRIVATE KEY-----\n",
            "encoded-secret\n",
            "-----END PRIVATE KEY-----\n",
            "fn after() {}\n",
        );
        assert_eq!(
            redact_source(source),
            concat!(
                "fn connect() {\n",
                "[redacted]\n",
                "[redacted]\n",
                "[redacted]\n",
                "[redacted]\n",
                "    safe_call();\n",
                "}\n",
                "[redacted]\n",
                "[redacted]\n",
                "[redacted]\n",
                "fn after() {}",
            )
        );

        let nested = concat!(
            "password = (\n",
            "    api_key = r#\"\n",
            "        nested-secret\n",
            "    \"#\n",
            ")\n",
            "safe_call()\n",
        );
        assert_eq!(
            redact_source(nested),
            concat!(
                "[redacted]\n",
                "[redacted]\n",
                "[redacted]\n",
                "[redacted]\n",
                "[redacted]\n",
                "safe_call()",
            )
        );
    }
    #[test]
    fn unknown_multiline_credential_syntax_fails_closed() {
        // 7-case matrix: each continuation secret must not survive, and
        // surrounding non-sensitive lines stay visible where the span is
        // understood.
        let cases: &[(&str, &str)] = &[
            // template string
            (
                "const password = `first\nsecond-secret`;\nsafe_call();\n",
                "second-secret",
            ),
            // backslash splice
            (
                "password = \"first\" \\\n    \"second-secret\"\nsafe_call()\n",
                "second-secret",
            ),
            // Rust raw string (regression)
            (
                "let password = r#\"first\nsecond-secret\"#;\nsafe_call();\n",
                "second-secret",
            ),
            // single-quoted key
            (
                "cfg = {'password': (\n    'second-secret',\n)}\nsafe_call()\n",
                "second-secret",
            ),
            // concatenation operator continuation
            (
                "password = \"first\" +\n    \"second-secret\"\nsafe_call()\n",
                "second-secret",
            ),
            // heredoc
            (
                "password = <<EOF\nsecond-secret\nEOF\nsafe_call()\n",
                "second-secret",
            ),
            // Lua long bracket
            (
                "password = [[first\nsecond-secret]]\nsafe_call()\n",
                "second-secret",
            ),
        ];
        for (src, secret) in cases {
            let out = redact_source(src);
            assert!(!out.contains(secret), "{src:?} -> {out:?}");
            assert!(out.contains("safe_call"), "{src:?} -> {out:?}");
        }
        // Heredoc/long-bracket markers inside a quoted credential are
        // string contents, not syntax: the enclosing span still governs.
        for src in [
            "let password = r#\"<<EOF\nEOF\nsecond-secret\"#;\nsafe_call();\n",
            "const password = `[[\\n]]\\nsecond-secret`;\nsafe_call();\n",
            "password = \"<<EOF\"\nsafe_call()\n",
        ] {
            let out = redact_source(src);
            assert!(!out.contains("second-secret"), "{src:?} -> {out:?}");
            assert!(out.contains("safe_call"), "{src:?} -> {out:?}");
        }
        // Unclosed span: whole file falls back to the old gate.
        let unclosed = "safe_before();\nconst password = `first\nsecond-secret\nsafe_after();\n";
        let out = redact_source(unclosed);
        assert!(!out.contains("second-secret"));
        assert!(!out.contains("safe_before"), "{out:?}");
        assert!(!out.contains("safe_after"), "{out:?}");
        // Usability: a typed parameter declaration stays visible.
        assert_eq!(
            redact_source("fn connect_remote(password: String) {}"),
            "fn connect_remote(password: String) {}"
        );
    }

    #[test]
    fn redact_source_scans_unicode_assignments_without_panicking() {
        let src = "// safe\nfn f() { let password = 获取(); }\n";
        let out = redact_source(src);
        assert!(out.contains("// safe"), "{out}");
        assert!(!out.contains("获取"), "{out}");
    }

    #[test]
    fn redact_source_skips_block_comments_before_credential_values() {
        let src = "password: /* note */ \"example-value\",\nsafe_call();\n";
        let out = redact_source(src);
        assert!(!out.contains("example-value"), "{out}");
        assert!(out.contains("safe_call"), "{out}");
    }

    #[test]
    fn redact_source_covers_static_computed_credential_keys() {
        let src = "const cfg = { [\"password\"]: \"example-value\" };\nsafe_call();\n";
        let out = redact_source(src);
        assert!(!out.contains("example-value"), "{out}");
        assert!(out.contains("safe_call"), "{out}");
    }
}
