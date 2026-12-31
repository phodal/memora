//! Exact text is available even during the initial SQLite transaction. Only
//! read the same visible, bounded files as the parser. A line is not a symbol.
use super::{Hit, Location, Results};
use anyhow::{Result, ensure};
use std::{path::Path, thread};

pub(super) fn identifier(task: &str) -> bool {
    task.len() <= 180
        && task.starts_with(|c: char| c.is_alphabetic() || c == '_')
        && task.chars().all(|c| c.is_alphanumeric() || c == '_')
}

// Enhance only the winning line, without publishing a partial index or
// pretending that callers and callees have already been resolved.
fn preview(root: &Path, hit: &mut Hit) -> Result<()> {
    let path = &hit.location.path;
    if !crate::parse::supports(Path::new(path)) {
        return Ok(());
    }
    let Some(src) = crate::read(root, path)? else {
        return Ok(());
    };
    if let Some(symbol) = crate::parse::extract_path(Path::new(path), &src)?
        .0
        .into_iter()
        .find(|s| s.name == hit.location.name && s.start == hit.location.start)
        && let Some(chunk) = symbol.chunks.into_iter().next()
    {
        hit.snippet = chunk.body;
        hit.snippet_start = chunk.first;
        hit.snippet_end = chunk.last;
        hit.location.end = symbol.end;
    }
    Ok(())
}

pub(super) fn search(root: &Path, paths: &[String], task: &str, limit: usize) -> Result<Results> {
    ensure!(
        !paths.is_empty(),
        "run code-index in this Git project first"
    );
    let lanes = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    // Each reader retains only its own best K lines. Stable ordering is
    // independent of disk latency, and a common literal cannot exhaust memory.
    let mut lines = thread::scope(|scope| -> Result<Vec<_>> {
        let mut readers = Vec::new();
        for part in paths.chunks(paths.len().div_ceil(lanes)) {
            readers.push(scope.spawn(move || -> Result<Vec<_>> {
                let mut best: Vec<(_, String)> = Vec::new();
                for path in part {
                    let Some(src) = crate::read(root, path)? else {
                        continue;
                    };
                    if !src.contains(task) {
                        continue;
                    }
                    for (n, line) in src.lines().enumerate() {
                        let Some(offset) = line.find(task) else {
                            continue;
                        };
                        if memora_storage::sensitive(line) {
                            continue;
                        }
                        let declaration = line[..offset]
                            .split_whitespace()
                            .next_back()
                            .is_some_and(|word| {
                                matches!(
                                    word,
                                    "fn" | "func"
                                        | "struct"
                                        | "enum"
                                        | "type"
                                        | "trait"
                                        | "impl"
                                        | "function"
                                        | "class"
                                        | "interface"
                                        | "def"
                                        | "const"
                                )
                            });
                        let key = (!declaration, super::generated(path), path, n + 1);
                        if best.len() == limit && key >= best[limit - 1].0 {
                            continue;
                        }
                        let start = line[..offset]
                            .char_indices()
                            .rev()
                            .nth(100)
                            .map_or(0, |(i, _)| i);
                        let excerpt = line[start..].chars().take(400).collect::<String>();
                        let at = best.partition_point(|(k, _)| *k < key);
                        best.insert(at, (key, excerpt));
                        best.truncate(limit);
                    }
                }
                Ok(best)
            }));
        }
        let mut all = Vec::new();
        for reader in readers {
            all.extend(
                reader
                    .join()
                    .map_err(|_| anyhow::anyhow!("source reader failed"))??,
            );
        }
        Ok(all)
    })?;
    lines.sort_unstable_by_key(|(key, _)| *key);
    let mut hits: Vec<Hit> = lines
        .into_iter()
        .take(limit)
        .map(|((_, _, path, n), snippet)| line_hit(path, task, n, snippet))
        .collect();
    if identifier(task)
        && let Some(first) = hits.first_mut()
    {
        preview(root, first)?;
    }
    Ok(Results {
        hits,
        literal_only: true,
        dispatches: vec![],
        semantic: false,
        offline: false,
        stale: vec![],
        project: root.to_string_lossy().into_owned(),
        full_semantic_weight: false,
        checked: Default::default(),
        quantity_chunks: Vec::new(),
        scored_symbols: Vec::new(),
        ranked_symbols: Vec::new(),
        #[cfg(feature = "partial-bench")]
        dense_ranks: Default::default(),
    })
}

pub(super) fn line_hit(path: &str, task: &str, n: usize, snippet: String) -> Hit {
    location_hit(
        Location {
            path: path.into(),
            name: task.into(),
            kind: "text".into(),
            start: n,
            end: n,
            call_line: None,
            call_sites: Vec::new(),
            resolution: None,
            confidence: None,
        },
        snippet,
    )
}

pub(super) fn location_hit(location: Location, snippet: String) -> Hit {
    let n = location.start;
    Hit {
        location,
        snippet,
        opening_lines: vec![],
        snippet_start: n,
        snippet_end: n,
        purpose: None,
        calls: vec![],
        callers: vec![],
        callees: vec![],
        expanded_from: None,
        imported_from: None,
        implementation_basis: None,
        identifier: None,
        lexical_rank: None,
        similarity: None,
        references: vec![],
    }
}
