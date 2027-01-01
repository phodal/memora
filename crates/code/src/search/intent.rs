//! Separate request language from quoted evidence. Preserve byte offsets
//! so a detected question can still select its action in the original task.
use super::{language::Language, source::SourcePreference};
use pulldown_cmark::{Event, Parser, Tag};

// Graph requests are a set. A second relationship never discards the first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Intent(u8);

impl Intent {
    pub const GENERAL: Self = Self(0);
    pub const IMPLEMENTATION: Self = Self(1);
    pub const CALLERS: Self = Self(2);
    pub const IMPACT: Self = Self(4);
    pub const TESTS: Self = Self(8);

    pub fn has(self, role: Self) -> bool {
        self.0 & role.0 != 0
    }

    pub fn incoming(self) -> bool {
        self.has(Self::CALLERS) || self.has(Self::IMPACT)
    }

    // File-level implementation overrides can displace another requested
    // relation. Only allow them on an unqualified or implementation-only read.
    pub fn implementation_only_or_general(self) -> bool {
        matches!(self, Self::GENERAL | Self::IMPLEMENTATION)
    }

    pub fn detect(task: &str) -> Self {
        Analysis::parse(&visible_prose(task)).intent
    }
}

/// Whether the request explicitly scopes retrieval to a test, including a
/// question about the implementation named by a preceding test phrase.
pub(crate) fn explicit_test_scope(task: &str) -> bool {
    let query = Query::parse(task);
    query.intent == Intent::TESTS || query.anchor_end.is_some()
}

#[derive(Default)]
struct Analysis {
    intent: Intent,
    question: Option<(usize, usize)>,
    anchor_end: Option<usize>,
    source: SourcePreference,
    negatives: Vec<std::ops::Range<usize>>,
    excludes_tests: bool,
}

static GRAMMAR: std::sync::LazyLock<std::collections::HashMap<&str, &str>> =
    std::sync::LazyLock::new(|| {
        include_str!("../../data/query-grammar.tsv")
            .lines()
            .filter_map(|row| row.split_once('\t'))
            .collect()
    });

fn is_clause_modifier(word: &str) -> bool {
    matches!(
        word.to_ascii_lowercase().as_str(),
        "exactly"
            | "precisely"
            | "actually"
            | "specifically"
            | "currently"
            | "really"
            | "usually"
            | "typically"
            | "normally"
            | "originally"
            | "eventually"
            | "finally"
            | "recently"
            | "previously"
            | "generally"
            | "simply"
            | "merely"
            | "clearly"
            | "directly"
            | "immediately"
            | "just"
            | "even"
            | "still"
            | "already"
            | "also"
            | "only"
            | "quite"
            | "rather"
            | "else"
    )
}

/// Relative clauses keep a descriptive test phrase. Skip adverbs so
/// `where exactly does` remains an implementation question.
fn relative_clause_after(rest: &str) -> bool {
    let mut rest = rest.trim_start();
    if !rest.chars().next().is_some_and(char::is_alphabetic) {
        return false;
    }
    loop {
        let (len, tag) = token(rest);
        if tag == "aux" {
            return false;
        }
        let next = rest[len..].trim_start();
        let word = &rest[..len];
        if is_clause_modifier(word)
            && next.chars().next().is_some_and(char::is_alphabetic)
            && token(next).1 == "aux"
        {
            rest = next;
            continue;
        }
        return rest.chars().next().is_some_and(char::is_alphabetic);
    }
}

pub(super) fn token(text: &str) -> (usize, &'static str) {
    let first = text.chars().next().unwrap();
    if super::han(first) {
        // Longest annotated form. Unknown Han characters remain individually
        // addressable, so an unfamiliar noun cannot swallow the next cue.
        static MAX: std::sync::LazyLock<usize> =
            std::sync::LazyLock::new(|| GRAMMAR.keys().map(|word| word.len()).max().unwrap());
        let mut matched = (first.len_utf8(), "");
        for (i, c) in text
            .char_indices()
            .take_while(|(i, c)| *i < *MAX && super::han(*c))
        {
            let end = i + c.len_utf8();
            if let Some(&tag) = GRAMMAR.get(&text[..end]) {
                matched = (end, tag);
            }
        }
        return matched;
    }
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '\'' | '’')) || super::han(c))
        .unwrap_or(text.len());
    if end == 0 {
        return (first.len_utf8(), "");
    }
    let word = &text[..end];
    let tag = GRAMMAR.get(word).copied().or_else(|| {
        // UD separates contracted auxiliaries and particles. Recover the
        // suffix when the writer supplied the original contraction.
        let split = word.find(['\'', '’'])?;
        let (start, _) = word[..split].char_indices().next_back()?;
        GRAMMAR.get(&word[start..]).copied()
    });
    (end, tag.unwrap_or(""))
}

impl Analysis {
    fn parse(text: &str) -> Self {
        let mut result = Self::default();
        let mut negative_start = 0;
        let mut passive = false;
        let mut negated = false;
        let mut test_end = None;
        let mut test_target = false;
        let mut nominal = false;
        let mut adposition = false;
        let mut modal = false;
        let mut call = false;
        let mut i = 0;
        while i < text.len() {
            let (len, tag) = token(&text[i..]);
            let end = i + len;
            let part = &text[i..end];
            // An attached relative clause describes a requested test.
            // An auxiliary before the subject instead starts an interrogative.
            let attached_test_relative = matches!(part, "where" | "wherein" | "when")
                && test_end.is_some_and(|stop| text[stop..i].chars().all(char::is_whitespace))
                && relative_clause_after(text[end..].trim_start());
            if tag == "cc"
                || (tag == "relative" && !modal)
                || part.starts_with([
                    ',', '.', ';', ':', '，', '。', '；', '：', '!', '！', '?', '？', '\n',
                ])
            {
                if negated {
                    result.negatives.push(negative_start..i);
                }
                negated = false;
                modal = false;
            }
            if tag == "neg" && !negated {
                negated = true;
                negative_start = end;
            } else if negated && tag == "aux" {
                modal = true;
            } else if matches!(tag, "wh" | "wh-det")
                && !attached_test_relative
                && !negated
                && result.question.is_none()
            {
                nominal = tag == "wh-det" && !adposition;
                result.question = Some((i, end));
            } else if matches!(tag, "aux" | "clf")
                && let Some((start, after)) = result.question
                && text[after..i].trim().is_empty()
            {
                result.question = Some((start, end));
            }
            if !part.trim().is_empty() {
                adposition = tag == "adp";
            }
            let role = match tag {
                "test" => {
                    if negated {
                        let modifier = text[negative_start..i].trim();
                        if !modifier.is_empty() {
                            result.source.excluded_test_terms.push(modifier.to_owned());
                        } else {
                            result.excludes_tests = true;
                        }
                    } else {
                        test_end.get_or_insert(end);
                        test_target |= result.question.is_some();
                    }
                    Intent::TESTS
                }
                "definition" | "implementation" => Intent::IMPLEMENTATION,
                "impact" => Intent::IMPACT,
                "callee" => Intent::IMPLEMENTATION,
                "caller" if passive => Intent::IMPLEMENTATION,
                "caller" => Intent::CALLERS,
                "call"
                    if text
                        .get(end..)
                        .is_some_and(|tail| !tail.is_empty() && token(tail).1 == "nominalizer") =>
                {
                    if passive {
                        Intent::IMPLEMENTATION
                    } else {
                        Intent::CALLERS
                    }
                }
                // In a Han verb-object question the interrogative after the
                // call verb asks for its target, not for incoming callers.
                "call"
                    if part.chars().all(super::han)
                        && !passive
                        && result.question.is_none()
                        && ["哪", "什么"]
                            .iter()
                            .any(|word| text[end..].trim_start().starts_with(word)) =>
                {
                    Intent::IMPLEMENTATION
                }
                "call" => {
                    call |= !negated;
                    Intent::GENERAL
                }
                _ => Intent::GENERAL,
            };
            if !part.trim().is_empty() {
                passive = tag == "passive";
            }
            // A negative occurrence supplies no positive vote. It cannot
            // revoke a separately requested object of the same role.
            if !negated {
                result.intent.0 |= role.0;
                result.source.observe(tag);
            }
            i = end;
        }
        if negated {
            result.negatives.push(negative_start..text.len());
        }
        // A test already named before the question is a possible starting
        // point. The later graph walk must still verify the test and callee.
        if let (Some(stop), Some((pivot, _))) = (test_end, result.question)
            && stop <= pivot
            && !test_target
            && !result.intent.has(Intent::CALLERS)
        {
            result.anchor_end = Some(stop);
            result.intent.0 &= !Intent::TESTS.0;
            result.intent.0 |= Intent::IMPLEMENTATION.0;
        } else if call && result.intent == Intent::GENERAL && result.question.is_some() {
            result.intent = Intent::CALLERS;
        }
        // A determiner names a requested object. Without an explicit test
        // anchor, truncating its modifiers can make an unrelated callee win.
        if nominal && result.anchor_end.is_none() {
            result.question = None;
        }
        result
    }
}

/// The main search pipeline uses one projection for all routing decisions.
/// Mask exclusions at their original byte offsets, retaining literal references.
pub(super) struct Query<'a> {
    pub raw: &'a str,
    pub retrieval: std::borrow::Cow<'a, str>,
    pub requested: std::collections::BTreeSet<String>,
    pub rejected: std::collections::BTreeSet<String>,
    pub excluded_languages: Vec<Language>,
    pub prose: String,
    pub intent: Intent,
    pub question: Option<(usize, usize)>,
    pub anchor_end: Option<usize>,
    pub language: Option<Language>,
    pub source: SourcePreference,
    pub quoted_call: bool,
}

impl<'a> Query<'a> {
    pub fn excludes(&self, path: &str) -> bool {
        !self.excluded_languages.is_empty()
            && !self.source.files.contains_key(path)
            && Language::of(path.as_ref())
                .is_some_and(|lang| self.excluded_languages.contains(&lang))
    }

    pub fn parse(raw: &'a str) -> Self {
        Self::parse_with_identifiers(raw, false)
    }

    pub(super) fn parse_with_identifiers(raw: &'a str, include_simple: bool) -> Self {
        let mut names = Vec::new();
        let mut inline = Vec::new();
        let Projection {
            text: mut prose,
            quoted_call,
            files,
            identifiers,
            ..
        } = project_with_names(raw, |i, name| {
            if include_simple && raw[i..].starts_with('`') && super::literal::identifier(name) {
                let start = i + raw[i..].len() - raw[i..].trim_start_matches('`').len();
                if raw[start..].starts_with(name) {
                    inline.push(start..start + name.len());
                }
            }
            if let Some(key) = super::qualified_method(name) {
                names.push((i, key));
            }
        });

        let Analysis {
            intent,
            question,
            anchor_end,
            mut source,
            negatives,
            ..
        } = Analysis::parse(&prose.to_ascii_lowercase());
        let mut requested = std::collections::BTreeSet::new();
        let mut rejected = std::collections::BTreeSet::new();
        let mut negatives = negatives;
        for (i, name) in names {
            // An imperative exclusion has a named object. Do not interpret
            // a mention of the verb inside a code sample as an instruction.
            let prefix = prose[..i].trim_end();
            if let Some(verb) = prefix.split_whitespace().next_back()
                && verb.eq_ignore_ascii_case("exclude")
                && !negatives.iter().any(|r| r.contains(&i))
            {
                let end = raw[i..]
                    .find(|c: char| {
                        !(c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '`'))
                    })
                    .map_or(raw.len(), |n| n + i);
                negatives.push(prefix.len() - verb.len()..end);
            }
            if negatives.iter().any(|r| r.contains(&i)) {
                rejected.insert(name);
            } else {
                requested.insert(name);
            }
        }
        negatives.sort_by_key(|r| r.start);
        rejected.retain(|key| !requested.contains(key));
        source.finish(raw, intent);
        // For long issue reports a path outside the heading can corroborate
        // a retrieved symbol, but cannot nominate a whole file on its own.
        let heading =
            super::focus::Focus::split(raw).and_then(|(title, _)| raw.substr_range(title));
        for (offset, path) in files {
            let next = negatives.partition_point(|r| r.end <= offset);
            if !negatives.get(next).is_some_and(|r| r.contains(&offset)) {
                let direct = heading.as_ref().is_none_or(|r| r.contains(&offset));
                *source.files.entry(path).or_default() |= direct;
            }
        }
        // Preserve the spelling of standalone identifiers without
        // reintroducing link destinations, samples or excluded objects.
        for span in identifiers.into_iter().chain(inline) {
            prose.replace_range(span.clone(), &raw[span]);
        }
        let mut retrieval = std::borrow::Cow::Borrowed(raw);
        let mut excluded_languages = Vec::new();
        for span in negatives {
            // Negation can describe the desired behavior. Exclude a span
            // from recall only with evidence of a named object or scope.
            let language = Language::request(&prose[span.clone()]);
            let object = raw[span.clone()]
                .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '/' | '.'))
                .any(|word| compound_identifier(word) || file_name(word).is_some());
            if let Some(lang) = language {
                excluded_languages.push(lang);
            }
            let blank = " ".repeat(span.len());
            prose.replace_range(span.clone(), &blank);
            if language.is_some()
                || object
                || raw[span.clone()].contains('`')
                || rejected.iter().any(|name| {
                    raw[span.clone()].contains(name)
                        || raw[span.clone()].contains(&name.replace("::", "."))
                })
            {
                retrieval.to_mut().replace_range(span, &blank);
            }
        }
        let language = Language::request(&prose);
        excluded_languages.retain(|lang| Some(*lang) != language);
        Self {
            raw,
            retrieval,
            requested,
            rejected,
            excluded_languages,
            prose,
            intent,
            question,
            anchor_end,
            language,
            source,
            quoted_call,
        }
    }
}

/// Keep the projection used for routing separate from the text used to
/// retrieve named identifiers, including identifiers in quoted code.
pub(crate) fn affirmative_prose(raw: &str) -> String {
    let mut text = visible_prose(raw);
    for span in Analysis::parse(&text).negatives {
        text.replace_range(span.clone(), &" ".repeat(span.len()));
    }
    text
}

/// A noun followed directly by an open-class word may modify that
/// word. Use the existing grammar for clause and phrase boundaries.
pub(crate) fn task_head(tail: &str) -> bool {
    let next = tail.trim_start_matches([' ', '\t']);
    if !next.starts_with(char::is_alphanumeric) {
        return true;
    }
    let (n, tag) = token(next);
    matches!(
        tag,
        "adp" | "aux" | "cc" | "neg" | "relative" | "wh" | "wh-det"
    ) || FINITE.contains(&next[..n])
}

static FINITE: std::sync::LazyLock<std::collections::HashSet<&str>> =
    std::sync::LazyLock::new(|| {
        include_str!("../../data/finite-verbs.txt")
            .lines()
            .collect()
    });

/// Use the same exclusions as graph routing, but retain explicitly
/// named files and identifiers even if they are grammatical words.
pub(crate) fn history_keys(raw: &str) -> std::collections::BTreeSet<String> {
    let mut names = Vec::new();
    let Projection {
        mut text, files, ..
    } = project_with_names(raw, |i, name| {
        names.push((i, name.to_owned()));
    });
    let excluded = Analysis::parse(&text.to_ascii_lowercase()).negatives;
    for span in &excluded {
        text.replace_range(span.clone(), &" ".repeat(span.len()));
    }
    let mut keys = super::terms(&text)
        .split_whitespace()
        .filter(|t| t.len() > 1 && !super::function_word(t))
        .map(str::to_owned)
        .collect::<std::collections::BTreeSet<_>>();
    for (i, path) in files {
        names.push((
            i,
            path.rsplit_once('.')
                .map_or(&*path, |(stem, _)| stem)
                .to_owned(),
        ));
    }
    for (i, name) in names {
        if !excluded.iter().any(|range| range.contains(&i)) {
            keys.extend(super::terms(&name).split_whitespace().map(str::to_owned));
        }
    }
    keys
}

pub(crate) struct CallPosition<'a> {
    pub(crate) path: String,
    pub(crate) line: usize,
    rejected: Vec<&'a str>,
    excludes_tests: bool,
    query: Query<'a>,
}

impl<'a> CallPosition<'a> {
    pub(crate) fn parse(raw: &'a str) -> Option<Self> {
        if !raw.contains('`') || !raw.contains(':') {
            return None;
        }
        let projected = project(raw);
        if projected.positions.is_empty() {
            return None;
        }
        let analysis = Analysis::parse(&projected.text.to_ascii_lowercase());
        let mut positions = projected
            .positions
            .into_iter()
            .filter_map(|(offset, path, line)| {
                (!analysis.negatives.iter().any(|span| span.contains(&offset)))
                    .then_some((path, line))
            });
        let (path, line) = positions.next()?;
        if positions.any(|(other, row)| other != path || row != line) {
            return None;
        }
        let rejected = analysis
            .negatives
            .into_iter()
            .map(|range| &raw[range])
            .collect();
        Some(Self {
            path,
            line,
            rejected,
            excludes_tests: analysis.excludes_tests && !analysis.intent.has(Intent::TESTS),
            query: Query::parse(raw),
        })
    }

    pub(crate) fn permits(&self, path: &str, name: &str) -> bool {
        if self.query.excludes(path)
            || self.query.excluded_name(name)
            || self.query.source.excluded_test_path(path)
            || self.excludes_tests && super::source::test_path(path)
        {
            return false;
        }
        let leaf = name.rsplit("::").next().unwrap_or(name);
        let basename = path.rsplit('/').next().unwrap_or(path);
        let excludes_file = |reference: &str| {
            reference == path || !reference.contains('/') && reference == basename
        };
        !self.rejected.iter().any(|span| {
            span.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/' | ':'))
                .map(|word| word.trim_start_matches("./").trim_end_matches('.'))
                .any(|word| {
                    excludes_file(word)
                        || word == leaf
                        || word == name
                        || source_position(word).is_some_and(|(file, _)| excludes_file(&file))
                })
        })
    }
}

struct Projection {
    text: String,
    quoted_call: bool,
    files: Vec<(usize, String)>,
    positions: Vec<(usize, String, usize)>,
    identifiers: Vec<std::ops::Range<usize>>,
}

pub(crate) fn compound_identifier(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && s.bytes().any(|b| b.is_ascii_alphabetic())
        && ((s.bytes().any(|b| b.is_ascii_digit()) && s.bytes().any(|b| b.is_ascii_uppercase()))
            || s.contains('_')
            || s.as_bytes()
                .windows(2)
                .any(|p| p[0].is_ascii_lowercase() && p[1].is_ascii_uppercase()))
}

fn file_name(value: &str) -> Option<String> {
    let path = value.trim_start_matches("./");
    if path.is_empty()
        || path.starts_with('/')
        || path.contains("..")
        || !path
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '.' | '_' | '-' | '/'))
        || !crate::parse::supports(path.as_ref())
    {
        return None;
    }
    Some(path.to_owned())
}

fn source_position(value: &str) -> Option<(String, usize)> {
    let (path, line) = value.rsplit_once(':')?;
    if line.is_empty() || !line.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let line = line.parse::<usize>().ok().filter(|line| *line > 0)?;
    Some((file_name(path)?, line))
}

pub(super) fn visible_prose(task: &str) -> String {
    project(task).text.to_ascii_lowercase()
}

fn project(task: &str) -> Projection {
    project_with_names(task, |_, _| {})
}

fn project_with_names(task: &str, mut name: impl FnMut(usize, &str)) -> Projection {
    let mut files = Vec::new();
    let mut positions = Vec::new();
    let mut identifiers = Vec::new();
    let heading_end = task.len() - task.trim_start().len()
        + task.trim_start().lines().next().unwrap_or_default().len();
    let mut quoted_call = false;
    // Only source-backed Markdown text can express intent. Link destinations,
    // markup and code are still available in the unmodified retrieval query.
    let mut text: Vec<_> = task
        .bytes()
        .map(|b| if b == b'\n' { b } else { b' ' })
        .collect();
    let mut excluded_until = 0;
    for (event, span) in Parser::new(task).into_offset_iter() {
        if span.start < excluded_until {
            continue;
        }
        match event {
            Event::Start(Tag::BlockQuote(_) | Tag::CodeBlock(_) | Tag::HtmlBlock) => {
                excluded_until = span.end;
            }
            Event::Code(code) => {
                quoted_call |= span.end <= heading_end && code.contains('(');
                // A single path in backticks is explicit. Do not mine
                // arbitrary snippets for string literals or comments.
                if let Some((path, line)) = source_position(&code) {
                    positions.push((span.start, path, line));
                } else if let Some(path) = file_name(&code) {
                    files.push((span.start, path));
                } else {
                    if code
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':'))
                    {
                        name(span.start, &code);
                    }
                    if compound_identifier(&code)
                        && let Some(start) = task[span.clone()].find(code.as_ref())
                    {
                        let start = span.start + start;
                        identifiers.push(start..start + code.len());
                    }
                }
            }
            Event::Text(_) => text[span.clone()].copy_from_slice(&task.as_bytes()[span]),
            _ => {}
        }
    }
    let inline_count = files.len();
    let visible = std::str::from_utf8(&text).expect("whole Markdown spans");
    for value in visible.split(|c: char| {
        super::han(c) || !c.is_alphanumeric() && !matches!(c, '_' | '-' | '.' | '/')
    }) {
        let value = value.trim_end_matches('.');
        if !value.is_empty()
            && let Some(path) = file_name(value)
        {
            let span = visible
                .substr_range(value)
                .expect("split returns subslices");
            files.push((span.end - path.len(), path));
        }
    }
    // Hide the whole filename, including hyphenated components, while
    // preserving the punctuation that closes a negative clause.
    for (start, path) in &files[inline_count..] {
        text[*start..*start + path.len()].fill(b' ');
    }
    // Keep code-shaped tokens intact while identifying them. Splitting
    // punctuation first would turn a path or namespace into separate votes.
    let mut i = 0;
    while i < text.len() {
        let start = i;
        while i < text.len() && (text[i].is_ascii_alphanumeric() || b"_./\\:".contains(&text[i])) {
            i += 1;
        }
        if i == start {
            i += 1;
            continue;
        }
        // Sentence punctuation must survive masking so a negated name
        // cannot swallow an affirmative request in the next clause.
        let end = task[start..i].trim_end_matches(['.', ':']).len() + start;
        let token = &text[start..end];
        let qualified = token
            .windows(2)
            .any(|p| p == b"::" || (p[0] == b'.' && p[1].is_ascii_alphanumeric()));
        if qualified || token.iter().any(|b| b"_/\\".contains(b)) || text.get(i) == Some(&b'(') {
            name(start, &task[start..end]);
            if compound_identifier(&task[start..end]) && text.get(end) != Some(&b'(') {
                identifiers.push(start..end);
            }
            text[start..end].fill(b' ');
        }
    }
    Projection {
        text: String::from_utf8(text)
            .expect("only complete Markdown spans and ASCII bytes were masked"),
        quoted_call,
        files,
        positions,
        identifiers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn han_call_questions_distinguish_the_object_from_the_subject() {
        for q in ["结束时调用哪个函数？", "刷新之前调用 什么方法？"] {
            assert_eq!(Intent::detect(q), Intent::IMPLEMENTATION, "{q}");
        }
        for q in [
            "谁调用提交函数？",
            "哪些模块调用提交函数？",
            "谁调用哪个方法？",
        ] {
            assert_eq!(Intent::detect(q), Intent::CALLERS, "{q}");
        }
        assert!(!Intent::detect("不要调用哪个方法？").has(Intent::IMPLEMENTATION));
    }

    #[test]
    fn explicit_test_scope_keeps_test_anchor_before_a_question() {
        assert!(explicit_test_scope(
            "Find the test that checks a weak entity tag yields a complete response even when the requested If-Range tag text matches."
        ));
        assert!(explicit_test_scope(
            "Find the test showing a custom parser is visible to a grandchild plugin."
        ));
        assert!(!explicit_test_scope(
            "Locate the implementation that parses a weak entity tag."
        ));
    }

    #[test]
    fn call_positions_share_markdown_and_negation_boundaries() {
        for (text, path, line) in [
            ("Show `src/session.py:8`", "src/session.py", 8),
            ("查看 `./src/session.py:8` 这一处调用", "src/session.py", 8),
            (
                "Show `src/session.py:8`, not `src/session.py:9`.",
                "src/session.py",
                8,
            ),
            (
                "不看 `src/session.py:9`，查看 `src/session.py:8`。",
                "src/session.py",
                8,
            ),
        ] {
            let got = CallPosition::parse(text).unwrap_or_else(|| panic!("{text}"));
            assert_eq!((got.path.as_str(), got.line), (path, line));
        }
        for text in [
            "Not `src/session.py:8`.",
            "不要 `src/session.py:8`。",
            "Show `src/session.py:8` and `src/session.py:9`.",
            "Show `src/session.py:0`.",
            "Show `../session.py:8`.",
            "Show `/tmp/session.py:8`.",
            "Show the example:\n\n~~~text\n`src/session.py:8`\n~~~",
            "Show the example:\n\n> `src/session.py:8`",
            "Show the example [reference](src/session.py:8).",
        ] {
            assert!(CallPosition::parse(text).is_none(), "{text}");
        }
        let got = CallPosition::parse("Show `src/session.py:8` without tests.").unwrap();
        assert!(!got.permits("tests/test_helper.py", "fold_payload"));
        assert!(got.permits("src/helper.py", "fold_payload"));
        for text in [
            "Show `src/session.py:8`, without `helper.py`.",
            "Show `src/session.py:8`, not `fold_payload`.",
            "查看 `src/session.py:8`，不看 `helper.py`。",
            "Show `src/session.py:8` without helper.py.",
            "Show `src/session.py:8`, not `helper.py:12`.",
        ] {
            let got = CallPosition::parse(text).unwrap();
            assert!(
                !got.permits("src/helper.py", "Pipe::fold_payload"),
                "{text}"
            );
            assert!(got.permits("fallback.py", "Pipe::other"), "{text}");
        }
        let got = CallPosition::parse("Show `src/session.py:8` without `src/helper.py`.").unwrap();
        assert!(!got.permits("src/helper.py", "fold_payload"));
        assert!(got.permits("other/helper.py", "fold_payload"));
    }

    #[test]
    fn call_positions_do_not_nominate_files_for_ordinary_search() {
        let raw = "Show the call at `src/session.py:8` in `src/helper.py`.";
        let query = Query::parse(raw);
        assert!(query.source.files.contains_key("src/helper.py"));
        assert!(!query.source.files.contains_key("src/session.py"));
        assert_eq!(CallPosition::parse(raw).unwrap().path, "src/session.py");
    }

    #[test]
    fn lexical_query_preserves_code_when_the_words_are_grammatical() {
        use super::super::query;
        for (raw, expected) in [
            ("where", r#""where""#),
            ("where_in", r#""in" OR "where""#),
            ("Where is `from` defined?", r#""defined" OR "from""#),
            (
                "Where is client.from() defined?",
                r#""client" OR "defined" OR "from""#,
            ),
            (
                "Who would verify the revision?",
                r#""revision" OR "verify""#,
            ),
        ] {
            assert_eq!(query(raw), expected, "{raw}");
        }
    }

    #[test]
    fn punctuation_after_a_name_ends_negation() {
        for text in [
            "Do not inspect old_name. Show tests",
            "Do not inspect old_name: Show tests",
        ] {
            let q = Query::parse(text);
            assert!(q.intent.has(Intent::TESTS), "{text}");
            assert!(!q.retrieval.contains("old_name"), "{text}");
            assert!(q.retrieval.contains("Show tests"), "{text}");
        }
    }

    #[test]
    fn prepositions_preserve_polarity() {
        assert_eq!(
            Intent::detect("Show implementation without tests"),
            Intent::IMPLEMENTATION
        );
        assert!(Intent::detect("Show implementation with tests").has(Intent::TESTS));
    }

    #[test]
    fn contrasting_test_kinds_preserve_the_requested_role() {
        for task in [
            "看单元测试，不看集成测试",
            "Show unit tests but not integration tests",
            "No integration tests, only unit tests",
        ] {
            let query = Query::parse(task);
            assert_eq!(query.intent, Intent::TESTS, "{task}");
            assert!(query.source.preferred("tests/unit.rs", true));
            assert!(!query.source.preferred("tests/integration.rs", true));
        }
    }

    #[test]
    fn declarative_agents_and_patients_have_opposite_directions() {
        for task in ["查看调用方", "找到调用者", "List callers"] {
            assert_eq!(Intent::detect(task), Intent::CALLERS, "{task}");
        }
        for task in ["查看被调用方", "列出被调用者", "List callees"] {
            assert_eq!(Intent::detect(task), Intent::IMPLEMENTATION, "{task}");
        }
    }

    #[test]
    fn mixed_incoming_relations_cannot_choose_a_callee() {
        for task in [
            "Callers and impact, where does it write?",
            "调用方和影响，在哪里保存？",
        ] {
            let query = Query::parse(task);
            assert!(query.intent.has(Intent::CALLERS) && query.intent.has(Intent::IMPACT));
            assert!(super::super::first::Goal::parse(&query).action.is_none());
        }
    }

    #[test]
    fn excluded_tests_do_not_route_to_test_files() {
        for task in [
            "只看实现，不要测试。",
            "Show the implementation, not tests.",
        ] {
            let query = Query::parse(task);
            assert_eq!(query.intent, Intent::IMPLEMENTATION, "{task}");
            assert!(!query.source.preferred("tests/input.rs", true));
        }
    }

    #[test]
    fn joint_requests_do_not_select_tests_alone() {
        for task in ["实现和测试", "Show tests and implementation"] {
            let query = Query::parse(task);
            assert!(query.intent.has(Intent::TESTS), "{task}");
            assert!(query.intent.has(Intent::IMPLEMENTATION), "{task}");
            assert!(query.source.preferred("tests/input.rs", true));
        }
    }

    #[test]
    fn relative_clauses_describe_the_test_without_creating_a_question() {
        for text in [
            "Show the test where a warm cache uses the same clock.",
            "Find the test where cache is warm.",
            "Find the test where family is warm.",
            "Find the test where reply is empty.",
            "Find the test where assembly is built.",
            "Find tests wherein blank inputs produce an empty range.",
            "Look up the test when the journal becomes idle.",
        ] {
            let query = Query::parse(text);
            assert_eq!(query.intent, Intent::TESTS, "{text}");
            assert_eq!((query.question, query.anchor_end), (None, None), "{text}");
        }
        for text in [
            "In the journal test where does the worker flush?",
            "In the journal test where exactly does the worker flush?",
            "Journal tests, when is the clock initialized?",
            "In the journal test which method flushes the batch?",
        ] {
            let query = Query::parse(text);
            assert_eq!(query.intent, Intent::IMPLEMENTATION, "{text}");
            assert!(query.anchor_end.is_some(), "{text}");
        }
    }

    #[test]
    fn predicate_scope_and_nominal_questions() {
        let request = Query::parse("不会回写的测试由哪个函数提交账单？");
        assert!(request.anchor_end.is_some());
        assert_eq!(request.intent, Intent::IMPLEMENTATION);
        assert!(!Intent::detect("不要集成层的测试").has(Intent::TESTS));
        for task in [
            "消息在哪排队",
            "On retry, at which stage is the request enqueued?",
        ] {
            assert!(Query::parse(task).question.is_some(), "{task}");
        }
        for task in [
            "保存之前，哪个组件检查账单？",
            "After parsing, which module saves the invoice?",
        ] {
            assert!(Query::parse(task).question.is_none(), "{task}");
        }
    }

    #[test]
    fn relations_are_local_to_the_clause_and_question() {
        for task in ["不要实现，只看测试", "Tests but not implementation"] {
            assert_eq!(Intent::detect(task), Intent::TESTS, "{task}");
        }
        for task in ["Which test calls `save()`?", "哪些测试覆盖 `save()`？"] {
            let request = Query::parse(task);
            assert_eq!(request.intent, Intent::TESTS);
            assert_eq!(request.anchor_end, None);
        }
        for task in [
            "Payment test — what stores the record?",
            "支付测试由谁保存账单？",
        ] {
            let request = Query::parse(task);
            assert_eq!(request.intent, Intent::IMPLEMENTATION);
            assert!(request.anchor_end.is_some());
        }
        assert_eq!(
            Intent::detect("请分析 `测试` 和 `implementation`"),
            Intent::GENERAL
        );
        assert_eq!(Intent::detect("No tests. `which test?`"), Intent::GENERAL);
    }

    #[test]
    fn code_examples_do_not_choose_the_relation() {
        for mention in [
            "src/tests/load.rs",
            "test-handler.rs",
            "tests::load",
            "api.test()",
            "test_load",
            "caller_id",
            "[source](https://example.org/tests?mode=impact)",
            "[source](src/tests/例.rs)",
            "\n\n> 追踪测试\n>\n> > nested calls",
            "foo.impact",
            "`测试调用方`",
            "``foo `test` bar``",
            "\n\n> Which test calls it?",
            "\n\n~~~rs\n#[test] fn verify() {}\n~~~",
        ] {
            let task = format!("How is the cache invalidated? {mention}");
            assert_eq!(
                Intent::detect(&task),
                Intent::detect("How is the cache invalidated?"),
                "{task}"
            );
        }
        assert_eq!(Intent::detect("Investigate a regression"), Intent::GENERAL);
        assert_eq!(
            Intent::detect("Which test checks a regression?"),
            Intent::TESTS
        );
        assert_eq!(Intent::detect("Who calls `test_load`?"), Intent::CALLERS);
    }

    #[test]
    fn sentence_after_a_path_starts_a_new_scope() {
        let query = Query::parse("Not old.rs. Show tests in src/new.rs.");
        assert_eq!(query.intent, Intent::TESTS);
        assert_eq!(
            query.source.files.keys().collect::<Vec<_>>(),
            ["src/new.rs"]
        );
    }

    #[test]
    fn negative_predicates_can_describe_positive_search_targets() {
        for q in [
            "Records that have not been processed yet",
            "找出没有被处理过的记录",
            "Show entries that aren't visible",
        ] {
            assert_eq!(Query::parse(q).retrieval, q);
        }
    }

    #[test]
    fn only_prose_selects_a_language() {
        for task in [
            "查实现 cachePolicy，不要 Python",
            "Show cachePolicy without Python",
        ] {
            let q = Query::parse(task);
            assert_eq!(q.language, None);
            assert_eq!(q.excluded_languages, [Language::Python]);
            assert!(!q.retrieval.contains("Python"));
        }
        let q = Query::parse("Show `cache.rs` without otherName");
        assert!(q.retrieval.contains("cache.rs") && !q.retrieval.contains("otherName"));
        assert_eq!(q.retrieval.len(), q.raw.len());
        assert!(
            Query::parse("Find `without otherName`")
                .retrieval
                .contains("otherName")
        );
        for task in [
            "Go implementation without Python",
            "Go 实现，不要 Python",
            "Go implementation in `Python`?",
            "Go [example](rust)",
            "Go\n\n> Python",
        ] {
            assert_eq!(Query::parse(task).language, Some(Language::Go), "{task}");
        }
        assert_eq!(Query::parse("go to the cache").language, None);
        assert_eq!(Query::parse("Go and Python").language, None);
    }

    #[test]
    fn offsets_survive_unicode_and_markdown() {
        let inline = Query::parse("查看 `账单.rs`");
        assert_eq!(inline.source.files.get("账单.rs"), Some(&true));
        let task = "读取 `测试文件` 后，在哪里实现？";
        let clean = Query::parse(task).prose;
        assert_eq!(clean.len(), task.len());
        assert_eq!(clean.find("在哪里"), task.find("在哪里"));
        assert_eq!(Analysis::parse(&clean).intent, Intent::IMPLEMENTATION);
        assert_eq!(
            Intent::detect("**Which test** checks `a.b`?"),
            Intent::TESTS
        );
    }
}
