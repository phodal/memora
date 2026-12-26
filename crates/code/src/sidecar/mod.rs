//! Optional SCIP / LSP sidecar. Tree-sitter remains the offline default.
//! Missing indexes, missing language servers and timeouts degrade to the
//! existing graph without failing refresh or search.
mod lsp;
mod scip_ingest;

use anyhow::Result;
use rusqlite::Connection;
use std::path::Path;

#[derive(Debug, Default, Clone, Copy)]
pub struct SidecarReport {
    pub linked: usize,
    pub source: &'static str,
}

pub fn enrich(db: &Connection, project: &str, root: &Path) -> SidecarReport {
    match mode() {
        Mode::Off => SidecarReport {
            source: "off",
            ..SidecarReport::default()
        },
        Mode::Scip | Mode::Auto => {
            if let Ok(linked) = scip_ingest::ingest(db, project, root)
                && linked > 0
            {
                return SidecarReport {
                    linked,
                    source: "scip",
                };
            }
            if matches!(mode(), Mode::Auto) {
                return SidecarReport {
                    source: "tree-sitter",
                    ..SidecarReport::default()
                };
            }
            SidecarReport {
                source: "scip-miss",
                ..SidecarReport::default()
            }
        }
        Mode::Lsp => match lsp::enrich(db, project, root) {
            Ok(linked) => SidecarReport {
                linked,
                source: "lsp",
            },
            Err(_) => SidecarReport {
                source: "lsp-fallback",
                ..SidecarReport::default()
            },
        },
    }
}

#[derive(Clone, Copy)]
enum Mode {
    Auto,
    Off,
    Scip,
    Lsp,
}

fn mode() -> Mode {
    match std::env::var("MEMORA_SIDECAR")
        .unwrap_or_else(|_| "auto".into())
        .to_ascii_lowercase()
        .as_str()
    {
        "0" | "off" | "false" | "no" => Mode::Off,
        "scip" => Mode::Scip,
        "lsp" => Mode::Lsp,
        _ => Mode::Auto,
    }
}

pub(crate) fn symbol_at(
    db: &Connection,
    project: &str,
    path: &str,
    line: i64,
) -> Result<Option<i64>> {
    let mut stmt = db.prepare_cached(
        "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND f.path=?2 AND s.first_line<=?3 AND s.last_line>=?3
         ORDER BY (s.last_line-s.first_line), s.id LIMIT 2",
    )?;
    let ids = stmt
        .query_map(rusqlite::params![project, path, line], |r| {
            r.get::<_, i64>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(match ids.as_slice() {
        [id] => Some(*id),
        [first, second] => {
            let span = |id: i64| -> Result<i64> {
                Ok(db.query_row(
                    "SELECT last_line-first_line FROM code_symbol WHERE id=?",
                    [id],
                    |r| r.get(0),
                )?)
            };
            (span(*first)? < span(*second)?).then_some(*first)
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_sidecar_is_a_noop() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        let report = enrich(&db, "/tmp/missing-sidecar-project", Path::new("/tmp"));
        assert_eq!(report.linked, 0);
        assert!(matches!(report.source, "tree-sitter" | "off" | "scip-miss"));
    }

    #[test]
    fn same_line_definitions_with_equal_spans_are_ambiguous() {
        let db = rusqlite::Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        db.execute(
            "INSERT INTO code_file(id,project,path,digest) VALUES(1,'/p','a.rs','d')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
             VALUES(1,1,'a','a','function',4,4,'fn a(){}','[]'),
                    (2,1,'b','b','function',4,4,'fn b(){}','[]')",
            [],
        )
        .unwrap();
        assert_eq!(symbol_at(&db, "/p", "a.rs", 4).unwrap(), None);
    }
}
