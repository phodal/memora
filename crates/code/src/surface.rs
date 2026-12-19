//! Graph commands that entire-graph exposes beside def/neighbors/impact.
use crate::{CodeIndex, lang};
use anyhow::{Context, Result, bail};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct HealthReport {
    pub revision: String,
    pub files: usize,
    pub parsed_files: usize,
    pub skipped_files: usize,
    pub symbols: usize,
    pub relations: usize,
    pub languages: Vec<String>,
    pub degraded: bool,
}

#[derive(Debug, Serialize)]
pub struct Capabilities {
    pub semantic_languages: Vec<&'static str>,
    pub relations: Vec<&'static str>,
    pub commands: Vec<&'static str>,
}

impl CodeIndex<'_> {
    pub fn graph_query(&self, query: &str, limit: usize) -> Result<crate::Results> {
        self.search(query, limit, false, &[])
    }

    pub fn health(&self) -> Result<HealthReport> {
        let report = self.refresh()?;
        let files: i64 = self.db.query_row(
            "SELECT count(*) FROM code_file WHERE project=?",
            [self.project],
            |r| r.get(0),
        )?;
        let symbols: i64 = self.db.query_row(
            "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?",
            [self.project],
            |r| r.get(0),
        )?;
        let calls: i64 = self.db.query_row(
            "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file WHERE f.project=?",
            [self.project],
            |r| r.get(0),
        )?;
        let edges: i64 = self.db.query_row(
            "SELECT count(*) FROM code_edge e JOIN code_symbol s ON s.id=e.src JOIN code_file f ON f.id=s.file WHERE f.project=?",
            [self.project],
            |r| r.get(0),
        )?;
        let mut languages = std::collections::BTreeSet::new();
        let mut stmt = self
            .db
            .prepare("SELECT path FROM code_file WHERE project=?")?;
        let mut rows = stmt.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if let Some(language) = lang::name(std::path::Path::new(&path)) {
                languages.insert(language.to_string());
            }
        }
        let skipped = report.skipped;
        let parsed = files as usize;
        Ok(HealthReport {
            revision: crate::git::GitRepo::open(self.project)
                .and_then(|repo| repo.resolve("HEAD"))
                .unwrap_or_default(),
            files: parsed + skipped,
            parsed_files: parsed,
            skipped_files: skipped,
            symbols: symbols as usize,
            relations: (calls + edges) as usize,
            languages: languages.into_iter().collect(),
            degraded: skipped > 0 && skipped * 20 >= parsed + skipped,
        })
    }

    pub fn capabilities(&self) -> Capabilities {
        Capabilities {
            semantic_languages: lang::SEMANTIC_LANGUAGES.to_vec(),
            relations: vec![
                "CALLS",
                "IMPORTS",
                "USES_TYPE",
                "DATA_FLOW",
                "HANDLES_ROUTE",
            ],
            commands: vec![
                "query",
                "def",
                "explain",
                "neighbors",
                "impact",
                "commit",
                "diff",
                "checkpoint",
                "snapshot",
                "symbols",
                "edges",
                "scip",
                "health",
                "capabilities",
            ],
        }
    }

    pub fn symbols_ndjson(&self) -> Result<String> {
        self.refresh()?;
        let snapshot = self.snapshot_ndjson()?;
        Ok(snapshot
            .lines()
            .filter(|line| {
                line.contains("\"record_type\":\"symbol\"")
                    || line.contains("\"record_type\": \"symbol\"")
            })
            .collect::<Vec<_>>()
            .join("\n")
            + "\n")
    }

    pub fn edges_ndjson(&self, relation: Option<&str>) -> Result<String> {
        self.refresh()?;
        let snapshot = self.snapshot_ndjson()?;
        let relation = relation.map(str::to_ascii_uppercase);
        let mut lines: Vec<String> = Vec::new();
        for line in snapshot.lines() {
            if !(line.contains("\"record_type\":\"relation\"")
                || line.contains("\"record_type\": \"relation\""))
            {
                continue;
            }
            if let Some(relation) = &relation
                && !line.contains(&format!("\"type\":\"{relation}\""))
                && !line.contains(&format!("\"type\": \"{relation}\""))
            {
                continue;
            }
            lines.push(line.to_string());
        }
        let mut edges = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,COALESCE(s.stable_id,''),e.kind,e.name,e.line,
                    tf.path,t.qualified,t.kind,COALESCE(t.stable_id,'')
             FROM code_edge e
             JOIN code_symbol s ON s.id=e.src
             JOIN code_file f ON f.id=s.file
             LEFT JOIN code_symbol t ON t.id=e.target
             LEFT JOIN code_file tf ON tf.id=t.file
             WHERE f.project=?",
        )?;
        let mut rows = edges.query([self.project])?;
        while let Some(row) = rows.next()? {
            let kind: String = row.get(4)?;
            if relation.as_ref().is_some_and(|want| want != &kind) {
                continue;
            }
            let from_path: String = row.get(0)?;
            let from_qualified: String = row.get(1)?;
            let from_kind: String = row.get(2)?;
            let from_stored: String = row.get(3)?;
            let from_id = if from_stored.is_empty() {
                crate::identity::stable_id(&from_path, &from_kind, &from_qualified)
            } else {
                from_stored
            };
            let to_id = match (
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
            ) {
                (Some(path), Some(qualified), Some(symbol_kind), Some(stored)) => {
                    if stored.is_empty() {
                        crate::identity::stable_id(&path, &symbol_kind, &qualified)
                    } else {
                        stored
                    }
                }
                _ => format!("unresolved:{}", row.get::<_, String>(5)?),
            };
            lines.push(
                serde_json::json!({
                    "record_type": "relation",
                    "type": kind,
                    "from_id": from_id,
                    "to_id": to_id,
                    "name": row.get::<_, String>(5)?,
                    "line": row.get::<_, i64>(6)?,
                })
                .to_string(),
            );
        }
        Ok(lines.join("\n") + "\n")
    }

    pub fn scip_bytes(&self) -> Result<Vec<u8>> {
        self.refresh()?;
        let mut documents = Vec::new();
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.first_line",
        )?;
        let mut rows = stmt.query([self.project])?;
        let mut current = String::new();
        let mut symbols = Vec::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if path != current && !current.is_empty() {
                documents.push(scip_document(&current, &symbols));
                symbols.clear();
            }
            current = path;
            symbols.push((
                row.get::<_, String>(2)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(4)? as i32,
            ));
        }
        if !current.is_empty() {
            documents.push(scip_document(&current, &symbols));
        }
        let mut index = Vec::new();
        for document in documents {
            push_bytes(&mut index, 2, &document);
        }
        Ok(index)
    }

    pub fn checkpoint_change(&self, rev: &str) -> Result<(crate::CommitInfo, crate::ChangeSet)> {
        let repo = crate::git::GitRepo::open(self.project)?;
        let message = repo.message(rev)?;
        let checkpoint = message.lines().find_map(|line| {
            line.trim()
                .strip_prefix("Entire-Checkpoint:")
                .map(str::trim)
                .filter(|value| !value.is_empty())
        });
        let Some(checkpoint) = checkpoint else {
            bail!("commit {rev} has no Entire-Checkpoint trailer");
        };
        self.commit_change(checkpoint)
            .with_context(|| format!("checkpoint {checkpoint}"))
    }
}

fn scip_document(path: &str, symbols: &[(String, String, i32)]) -> Vec<u8> {
    let mut doc = Vec::new();
    push_bytes(&mut doc, 1, path.as_bytes());
    for (qualified, name, line) in symbols {
        let mut info = Vec::new();
        push_bytes(&mut info, 1, qualified.as_bytes());
        push_bytes(&mut info, 6, name.as_bytes());
        push_bytes(&mut doc, 3, &info);
        let mut occurrence = Vec::new();
        push_varint_field(&mut occurrence, 1, (*line - 1) as u64);
        push_bytes(&mut occurrence, 2, qualified.as_bytes());
        push_bytes(&mut doc, 2, &occurrence);
    }
    doc
}

fn push_bytes(out: &mut Vec<u8>, field: u8, bytes: &[u8]) {
    out.push((field << 3) | 2);
    push_varint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn push_varint_field(out: &mut Vec<u8>, field: u8, value: u64) {
    out.push(field << 3);
    push_varint(out, value);
}

fn push_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}
