//! Stable cross-version symbol identity. Line numbers never participate, so
//! ordinary edits and line shifts keep the same ID. Path, kind and qualified
//! name do participate; rename and move reconciliation happens in the differ.
//! Duplicate `(kind, qualified)` symbols in one file keep distinct IDs by
//! appending `#2`, `#3`, ... in source order.
use crate::parse::Symbol;
use std::collections::HashMap;

pub const STABLE_ID_VERSION: &str = "compound-v1";

pub fn stable_id(path: &str, kind: &str, qualified: &str) -> String {
    format!("{STABLE_ID_VERSION}:{path}:{kind}:{qualified}")
}

pub fn symbol_id(path: &str, symbol: &Symbol) -> String {
    stable_id(path, &symbol.kind, &symbol.qualified)
}

pub fn assign_ids(path: &str, symbols: &[Symbol]) -> Vec<String> {
    let mut seen = HashMap::<String, usize>::new();
    symbols
        .iter()
        .map(|symbol| {
            let base = symbol_id(path, symbol);
            let n = seen.entry(base.clone()).or_insert(0);
            *n += 1;
            if *n == 1 { base } else { format!("{base}#{n}") }
        })
        .collect()
}

pub fn language(path: &str) -> &'static str {
    crate::lang::name(std::path::Path::new(path)).unwrap_or("unknown")
}
