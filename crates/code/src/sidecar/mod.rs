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
         ORDER BY (s.last_line-s.first_line), s.id LIMIT 1",
    )?;
    let mut rows = stmt.query(rusqlite::params![project, path, line])?;
    Ok(rows.next()?.map(|r| r.get(0)).transpose()?)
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
}
