//! Numeric votes must come from code, including when a comment or string
//! begins in an earlier chunk. Never read the worktree at FTS nomination time.
use super::Quantity;
use crate::{CodeIndex, lang, postings::PassageRow};
use anyhow::Result;
use rusqlite::params;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Debug)]
pub(in crate::search) struct Passage {
    pub(super) id: i64,
    pub(super) lines: Vec<(usize, String)>,
}

// Line-local arithmetic cannot establish the value of one operand of a
// multiline calculation. Keep multiline comparisons and boolean conditions.
fn split_calculation(node: tree_sitter::Node<'_>) -> bool {
    matches!(node.kind(), "binary_expression" | "binary_operator")
        && node.start_position().row != node.end_position().row
        && node.child_by_field_name("operator").is_some_and(|op| {
            matches!(
                op.kind(),
                "+" | "-" | "*" | "/" | "%" | "**" | "//" | "<<" | ">>" | "^" | "&" | "|"
            )
        })
}

// Preserve byte and line coordinates. A string inside a macro, a nested
// Rust comment and a multiline template all need their enclosing grammar.
pub(super) fn executable<'a>(path: &str, src: &'a str) -> Option<Cow<'a, str>> {
    let path = Path::new(path);
    if !src.contains(['\n', '"', '\'', '`', '/', '#'])
        && matches!(
            lang::Family::of(path)?,
            lang::Family::Rust
                | lang::Family::Go
                | lang::Family::Python
                | lang::Family::JavaScript
                | lang::Family::TypeScript
        )
    {
        return Some(Cow::Borrowed(src));
    }
    let language = crate::parse::grammar(path)?;
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&language).ok()?;
    let tree = parser.parse(src, None)?;
    let mut cursor = tree.walk();
    let mut masked = None;
    loop {
        let node = cursor.node();
        let kind = node.kind();
        if lang::is_comment_kind(kind)
            || lang::is_literal_kind(kind)
            || matches!(kind, "heredoc_body" | "regex" | "regex_pattern")
            || split_calculation(node)
        {
            let bytes = masked.get_or_insert_with(|| src.as_bytes().to_vec());
            for b in &mut bytes[node.byte_range()] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
        } else if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return match masked {
                    Some(bytes) => String::from_utf8(bytes).ok().map(Cow::Owned),
                    None => Some(Cow::Borrowed(src)),
                };
            }
        }
    }
}

impl CodeIndex<'_> {
    pub(in crate::search) fn quantity_passages(
        &self,
        rows: &mut Vec<PassageRow>,
        quantities: &[Quantity],
    ) -> Result<Vec<Passage>> {
        // Avoid loading the surrounding symbol for ordinary FTS collisions.
        // A closing delimiter can precede real code on the same line.
        rows.retain(|r| {
            r.body.as_deref().is_some_and(|b| {
                b.lines().any(|l| {
                    quantities.iter().any(|q| {
                        q.matches(l)
                            || (l.contains(['"', '\'', '`']) || l.contains("*/"))
                                && q.quality(l).is_some()
                    })
                })
            })
        });
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT f.path,c.id,c.first_line,c.last_line,c.body
             FROM code_symbol s CROSS JOIN code_file f ON f.id=s.file
             CROSS JOIN code_chunk c ON c.symbol=s.id
             WHERE s.id=?1 AND f.project=?2 ORDER BY c.first_line,c.id",
        )?;
        let wanted: HashSet<_> = rows.iter().map(|r| r.chunk).collect();
        let mut covered = HashSet::new();
        let mut valid = HashMap::new();
        // Bound total parsing even when a common literal appears in hundreds
        // of huge definitions. Exhaustion drops the optional numeric vote.
        let mut budget = 4 * 1024 * 1024;
        'symbols: for row in rows.iter() {
            if !covered.insert(row.symbol) {
                continue;
            }
            let mut chunks = stmt.query(params![row.symbol, self.project])?;
            let mut source = String::new();
            let mut spans = Vec::new();
            let mut path = String::new();
            let mut last = None;
            while let Some(r) = chunks.next()? {
                let first = r.get::<_, u32>(2)? as usize;
                if let Some(n) = last {
                    // Long physical lines can be split between chunks.
                    if first == n + 1 {
                        source.push('\n');
                    } else if first != n {
                        continue 'symbols;
                    }
                } else {
                    path = r.get(0)?;
                }
                last = Some(r.get::<_, u32>(3)? as usize);
                let body = r.get_ref(4)?.as_str()?;
                if body.len() + 1 > budget {
                    break 'symbols;
                }
                budget -= body.len() + 1;
                let start = source.len();
                source.push_str(body);
                let id = r.get::<_, i64>(1)?;
                if wanted.contains(&id) {
                    spans.push((id, start..source.len()));
                }
            }
            let Some(code) = executable(&path, &source) else {
                continue;
            };
            for (id, span) in spans {
                let lines: Vec<_> = code[span]
                    .lines()
                    .enumerate()
                    .filter(|(_, line)| quantities.iter().any(|q| q.matches(line)))
                    .map(|(i, line)| (i, line.to_owned()))
                    .collect();
                if !lines.is_empty() {
                    valid.insert(id, lines);
                }
            }
        }
        let mut passages = Vec::new();
        rows.retain(|row| {
            let Some(lines) = valid.remove(&row.chunk) else {
                return false;
            };
            passages.push(Passage {
                id: row.chunk,
                lines,
            });
            true
        });
        Ok(passages)
    }
}
