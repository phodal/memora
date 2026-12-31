//! Numeric votes must come from code, including when a comment or string
//! begins in an earlier chunk. Never read the worktree at FTS nomination time.
use super::Quantity;
use crate::{CodeIndex, lang, postings::PassageRow};
use anyhow::Result;
use rusqlite::params;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    ops::Range,
    path::Path,
    thread,
};

#[derive(Debug)]
pub(in crate::search) struct Passage {
    pub(super) id: i64,
    pub(super) lines: Vec<(usize, String)>,
}

mod mask;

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
    let ranges = mask::ranges(language, src)?;
    if ranges.is_empty() {
        return Some(Cow::Borrowed(src));
    }
    let mut masked = src.as_bytes().to_vec();
    for span in ranges.iter() {
        for b in &mut masked[span.clone()] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }
    String::from_utf8(masked).ok().map(Cow::Owned)
}

struct Symbol {
    path: String,
    source: String,
    spans: Vec<(i64, Range<usize>)>,
}

impl Symbol {
    fn verify(&self, quantities: &[Quantity], valid: &mut HashMap<i64, Passage>) {
        let Some(code) = executable(&self.path, &self.source) else {
            return;
        };
        for (id, span) in &self.spans {
            let lines: Vec<_> = code[span.clone()]
                .lines()
                .enumerate()
                .filter(|(_, line)| quantities.iter().any(|q| q.quality(line).is_some()))
                .map(|(i, line)| (i, line.to_owned()))
                .collect();
            if !lines.is_empty() {
                valid.insert(*id, Passage { id: *id, lines });
            }
        }
    }
}

// SQLite stays on the calling thread. Distribute the largest definitions
// first, then restore the original FTS order by chunk ID in the caller.
fn verify_symbols(symbols: &mut [Symbol], quantities: &[Quantity]) -> HashMap<i64, Passage> {
    let bytes: usize = symbols.iter().map(|s| s.source.len()).sum();
    let lanes = if symbols.len() < 2 || bytes < 64 * 1024 {
        1
    } else {
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(6)
            .min(symbols.len())
    };
    if lanes > 1 {
        symbols.sort_unstable_by_key(|s| std::cmp::Reverse(s.source.len()));
    }
    let verify = |lane| {
        let mut valid = HashMap::new();
        for symbol in symbols.iter().skip(lane).step_by(lanes) {
            symbol.verify(quantities, &mut valid);
        }
        valid
    };
    if lanes == 1 {
        return verify(0);
    }
    thread::scope(|scope| {
        let workers: Vec<_> = (1..lanes)
            .map(|lane| scope.spawn(move || verify(lane)))
            .collect();
        let mut valid = verify(0);
        for worker in workers {
            valid.extend(worker.join().unwrap());
        }
        valid
    })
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
        let mut symbols = Vec::new();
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
            symbols.push(Symbol {
                path,
                source,
                spans,
            });
        }
        let mut valid = verify_symbols(&mut symbols, quantities);
        let mut passages = Vec::new();
        rows.retain(|row| {
            let Some(passage) = valid.remove(&row.chunk) else {
                return false;
            };
            passages.push(passage);
            true
        });
        Ok(passages)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_substitutions_keep_only_executable_quantity_evidence() {
        let source = "function render(payload) {\n  return `49152 ${\n    payload.length > 49152 ? '49152' : payload\n  } 49152`;\n}";
        for path in ["view.js", "view.ts"] {
            let code = executable(path, source).unwrap();
            assert_eq!(code.len(), source.len());
            assert_eq!(code.matches("49152").count(), 1);
            assert_eq!(code.find("49152"), source.find("49152 ?"));
            let q = Quantity::Bytes(49152, None);
            assert_eq!(q.quality(code.lines().nth(2).unwrap()), Some(true));
        }
    }

    #[test]
    fn syntax_mask_respects_floor_division_and_split_duration_arguments() {
        let q = Quantity::Bytes(49152, None);
        let line = "limit = 49152 // 2";
        assert_eq!(q.quality(&executable("a.py", line).unwrap()), None);
        assert_eq!(q.quality(&executable("a.js", line).unwrap()), Some(true));
        let source = "fn wait() { Duration::from_micros(\n 2500,\n); }";
        let code = executable("a.rs", source).unwrap();
        assert!(
            code.lines()
                .all(|l| Quantity::Millis(2500).quality(l).is_none())
        );
    }

    #[test]
    fn repeated_parallel_verification_preserves_chunk_ids_and_executable_coordinates() {
        let mut symbols: Vec<_> = (0..32)
            .map(|id| {
                let padding = "x".repeat(2400 + (id as usize * 17));
                let source =
                    format!("fn test{id}() {{ /* {padding}\n49152\n*/\nread(48 << 10);\n}}");
                let split = source.find("49152").unwrap();
                Symbol {
                    path: "sample.rs".to_string(),
                    spans: vec![(id * 2, 0..split), (id * 2 + 1, split..source.len())],
                    source,
                }
            })
            .collect();
        for _ in 0..2 {
            let passages = verify_symbols(&mut symbols, &[Quantity::Bytes(49152, None)]);
            assert_eq!(passages.len(), symbols.len());
            for id in 0..32 {
                let passage = &passages[&(id * 2 + 1)];
                assert_eq!(passage.id, id * 2 + 1);
                assert_eq!(passage.lines, [(2, "read(48 << 10);".to_string())]);
            }
        }
    }
}
