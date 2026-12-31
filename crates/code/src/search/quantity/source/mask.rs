//! Cache grammar-derived byte ranges only. A file edit, a different grammar,
//! or any change to the redacted text must produce an independent lookup.
use crate::lang;
use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::{Arc, LazyLock, Mutex},
};
use tree_sitter::Language;

type Key = (Language, blake3::Hash);
type Ranges = Arc<[Range<usize>]>;
const MAX_ENTRIES: usize = 4096;
const MAX_RANGES: usize = 2 * 1024 * 1024 / size_of::<Range<usize>>();

#[derive(Default)]
struct Cache {
    entries: HashMap<Key, Ranges>,
    order: VecDeque<Key>,
    count: usize,
}

impl Cache {
    fn insert(&mut self, key: Key, ranges: Ranges) {
        if ranges.len() > MAX_RANGES || self.entries.contains_key(&key) {
            return;
        }
        while self.entries.len() >= MAX_ENTRIES || self.count + ranges.len() > MAX_RANGES {
            let first = self.order.pop_front().unwrap();
            self.count -= self.entries.remove(&first).unwrap().len();
        }
        self.count += ranges.len();
        self.order.push_back(key.clone());
        self.entries.insert(key, ranges);
    }
}

// Line-local arithmetic cannot establish the value of one operand of a
// multiline calculation. Keep multiline comparisons and boolean conditions.
fn split_calculation(node: tree_sitter::Node<'_>, src: &str) -> bool {
    if !matches!(
        node.kind(),
        "binary_expression" | "binary_operator" | "call_expression"
    ) || node.start_position().row == node.end_position().row
    {
        return false;
    }
    if node.kind() == "call_expression" {
        // The bare argument on the next line no longer carries its unit.
        return node
            .child_by_field_name("function")
            .and_then(|name| name.utf8_text(src.as_bytes()).ok())
            .and_then(|name| name.rsplit("::").next())
            .and_then(super::super::duration_multiplier)
            .is_some();
    }
    node.child_by_field_name("operator").is_some_and(|op| {
        matches!(
            op.kind(),
            "+" | "-" | "*" | "/" | "%" | "**" | "//" | "<<" | ">>" | "^" | "&" | "|"
        )
    })
}

fn parse(language: &Language, src: &str) -> Option<Ranges> {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(language).ok()?;
    let tree = parser.parse(src, None)?;
    let mut cursor = tree.walk();
    let mut ranges = Vec::new();
    loop {
        let node = cursor.node();
        let kind = node.kind();
        // JS/TS template strings contain executable ${...} subtrees. Walk
        // those, masking the surrounding string fragments and escapes.
        if lang::is_comment_kind(kind)
            || (kind != "template_string" && lang::is_literal_kind(kind))
            || matches!(
                kind,
                "heredoc_body" | "regex" | "regex_pattern" | "escape_sequence" | "`"
            )
            || split_calculation(node, src)
        {
            ranges.push(node.byte_range());
        } else if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Some(ranges.into());
            }
        }
    }
}

pub(super) fn ranges(language: Language, src: &str) -> Option<Ranges> {
    static CACHE: LazyLock<Mutex<Cache>> = LazyLock::new(Mutex::default);
    let key = (language, blake3::hash(src.as_bytes()));
    if let Ok(cache) = CACHE.lock()
        && let Some(ranges) = cache.entries.get(&key)
    {
        return Some(ranges.clone());
    }
    // Do not hold the lock during parsing. Concurrent misses can compute
    // the same ranges independently and the first insertion wins.
    let spans = parse(&key.0, src)?;
    if let Ok(mut cache) = CACHE.lock() {
        cache.insert(key, spans.clone());
    }
    Some(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_text_in_different_grammars_and_edits_use_independent_masks() {
        let division = "value = 49152 // 2\n";
        let comment = || ranges(tree_sitter_javascript::LANGUAGE.into(), division).unwrap();
        let js = comment();
        assert_eq!(&division[js[0].clone()], "// 2");
        assert!(
            ranges(tree_sitter_python::LANGUAGE.into(), division)
                .unwrap()
                .is_empty()
        );
        assert!(
            ranges(
                tree_sitter_javascript::LANGUAGE.into(),
                "value = 49152 + 12\n"
            )
            .unwrap()
            .is_empty()
        );
        assert_eq!(js, comment());
    }

    #[test]
    fn mask_cache_bounds_entries_and_ranges_including_duplicate_inserts() {
        let mut cache = Cache::default();
        let key = |i: usize| {
            (
                tree_sitter_rust::LANGUAGE.into(),
                blake3::hash(&i.to_ne_bytes()),
            )
        };
        let small: Ranges = Arc::from([0..1, 2..4]);
        for i in 0..=MAX_ENTRIES {
            cache.insert(key(i), small.clone());
            cache.insert(key(i), small.clone());
        }
        assert!(!cache.entries.contains_key(&key(0)));
        assert_eq!(cache.order.len(), MAX_ENTRIES);
        assert_eq!(cache.count, 2 * MAX_ENTRIES);
        cache.insert(key(0), vec![0..1; MAX_RANGES].into());
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(cache.count, MAX_RANGES);
        cache.insert(key(1), vec![0..1; MAX_RANGES + 1].into());
        assert_eq!(cache.order.len(), 1);
        assert!(cache.entries.contains_key(&key(0)));
    }
}
