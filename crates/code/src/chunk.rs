//! Pack complete statements first. Fall back to lines, then Unicode characters
//! for individual statements or generated lines larger than the model input.
use std::collections::BTreeSet;
use tree_sitter::Node;

const SIZE: usize = 1100;
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Chunk {
    pub first: usize,
    pub last: usize,
    pub body: String,
    pub prefix: String,
}

pub(super) fn redacted_line(line: &str) -> &str {
    if memora_storage::sensitive(line) {
        "[redacted]"
    } else {
        line
    }
}

pub fn split(node: Node, src: &str, docs: &str) -> Vec<Chunk> {
    let mut boundaries = BTreeSet::new();
    let mut pending = vec![node];
    while let Some(n) = pending.pop() {
        if n.end_byte() - n.start_byte() < SIZE / 2 {
            continue;
        }
        let mut cursor = n.walk();
        for child in n.named_children(&mut cursor) {
            if child.start_position().row != child.end_position().row
                || matches!(
                    n.kind(),
                    "block" | "statement_block" | "class_body" | "match_block" | "declaration_list"
                )
            {
                boundaries.insert(child.end_position().row + 1);
            }
            pending.push(child);
        }
    }
    let first = node.start_position().row + 1;
    // Span-aware redaction, same as navigation: a multi-line credential
    // continuation must not enter the index just because its own line
    // does not match the per-line secret detector.
    let redacted = crate::navigation::redact_source(&src[node.byte_range()]);
    let mut chunks = pack_lines(redacted.lines(), first, &boundaries);
    // Keep documentation for retrieval but not in the displayed source range.
    if let Some((first, tail)) = chunks.split_first_mut() {
        let signature = first
            .body
            .lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(160)
            .collect::<String>();
        for c in tail {
            c.prefix = signature.clone();
        }
        let comment = docs
            .lines()
            .filter(|s| !memora_storage::sensitive(s))
            .collect::<Vec<_>>()
            .join("\n");
        let start = comment.char_indices().rev().nth(319).map_or(0, |(i, _)| i);
        first.prefix = comment[start..].to_string();
    }
    chunks
}

/// Resource bodies have already been redacted and joined with LF. Preserve
/// empty trailing lines and use the symbol's absolute line numbers.
pub(super) fn resource(body: &str, first: usize) -> Vec<Chunk> {
    pack_lines(body.split('\n'), first, &BTreeSet::new())
}

pub(crate) fn from_lines(src: &str, first: usize, last: usize) -> Vec<Chunk> {
    let lines = src.lines().collect::<Vec<_>>();
    if lines.is_empty() || first == 0 || first > lines.len() {
        return Vec::new();
    }
    let last = last.min(lines.len()).max(first);
    let body = lines[first - 1..last]
        .iter()
        .map(|line| {
            if memora_storage::sensitive(line) {
                "[redacted]"
            } else {
                *line
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    resource(&body, first)
}

fn pack_lines<'a>(
    source: impl Iterator<Item = &'a str>,
    first: usize,
    boundaries: &BTreeSet<usize>,
) -> Vec<Chunk> {
    let mut lines = Vec::new();
    for (offset, line) in source.enumerate() {
        let mut rest = line;
        while let Some((end, _)) = rest.char_indices().nth(SIZE) {
            lines.push((first + offset, &rest[..end], SIZE));
            rest = &rest[end..];
        }
        lines.push((first + offset, rest, rest.chars().count()));
    }
    let mut chunks = Vec::new();
    let mut start = 0;
    while start < lines.len() {
        let mut end = start;
        let mut cut = None;
        let mut used = 0;
        while end < lines.len() {
            let (number, _, len) = lines[end];
            if used + len > SIZE {
                break;
            }
            used += len + 1;
            end += 1;
            if used >= SIZE / 2 && boundaries.contains(&number) {
                cut = Some(end);
            }
        }
        if end < lines.len() {
            end = cut.unwrap_or(end);
        }
        let body = lines[start..end]
            .iter()
            .map(|line| line.1)
            .collect::<Vec<_>>()
            .join("\n");
        chunks.push(Chunk {
            first: lines[start].0,
            last: lines[end - 1].0,
            body,
            prefix: String::new(),
        });
        start = end;
    }
    chunks
}
