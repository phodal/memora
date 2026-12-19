//! Working-tree definition, explanation, neighbor and snapshot queries.
use crate::{
    CodeIndex,
    identity::{self, STABLE_ID_VERSION},
    provenance::{self, Provenance},
};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct SymbolCard {
    pub id: String,
    pub path: String,
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub is_test: bool,
    pub snippet: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Neighbor {
    pub symbol: SymbolCard,
    pub direction: String,
    pub relation: String,
    pub line: usize,
    pub resolution: Option<String>,
    pub confidence: Option<f64>,
    pub provenance: Provenance,
}

#[derive(Clone, Debug, Serialize)]
pub struct DefResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExplainResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub callers: Vec<Neighbor>,
    pub callees: Vec<Neighbor>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NeighborResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub neighbors: Vec<Neighbor>,
}

impl CodeIndex<'_> {
    pub fn def(&self, name: &str, file: Option<&str>) -> Result<DefResult> {
        self.refresh()?;
        Ok(DefResult {
            query: name.into(),
            definitions: self.lookup(name, file)?,
        })
    }

    pub fn explain(&self, name: &str, file: Option<&str>) -> Result<ExplainResult> {
        self.refresh()?;
        let definitions = self.lookup(name, file)?;
        let mut callers = Vec::new();
        let mut callees = Vec::new();
        if definitions.len() == 1 {
            callers = self.neighbors_of(&definitions[0], "in", "CALLS", 1)?;
            callees = self.neighbors_of(&definitions[0], "out", "CALLS", 1)?;
        }
        Ok(ExplainResult {
            query: name.into(),
            definitions,
            callers,
            callees,
        })
    }

    pub fn graph_neighbors(
        &self,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<NeighborResult> {
        self.refresh()?;
        let definitions = self.lookup(name, file)?;
        let mut neighbors = Vec::new();
        if definitions.len() == 1 {
            neighbors = self.neighbors_of(&definitions[0], direction, relation, depth.max(1))?;
        }
        Ok(NeighborResult {
            query: name.into(),
            definitions,
            neighbors,
        })
    }

    pub fn snapshot_ndjson(&self) -> Result<String> {
        self.refresh()?;
        let mut lines = Vec::new();
        lines.push(serde_json::json!({
            "record_type": "header",
            "schema_version": "1.0",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
        }));
        let mut files = self
            .db
            .prepare("SELECT path,digest FROM code_file WHERE project=? ORDER BY path")?;
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            lines.push(serde_json::json!({
                "record_type": "file",
                "id": format!("file:{path}"),
                "path": path,
                "digest": row.get::<_, String>(1)?,
                "language": identity::language(&path),
            }));
        }
        let mut imports = self.db.prepare(
            "SELECT f.path,i.module,i.target FROM code_import i
             JOIN code_file f ON f.id=i.file WHERE f.project=? AND i.target IS NULL
             ORDER BY f.path,i.module",
        )?;
        let mut seen_ext = std::collections::BTreeSet::new();
        let mut rows = imports.query([self.project])?;
        while let Some(row) = rows.next()? {
            let module: String = row.get(1)?;
            if seen_ext.insert(module.clone()) {
                lines.push(serde_json::json!({
                    "record_type": "external",
                    "id": format!("external:import:{module}"),
                    "kind": "import",
                    "value": module,
                }));
            }
        }
        let mut symbols = self.db.prepare(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''), COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.first_line,s.qualified",
        )?;
        let mut rows = symbols.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let kind: String = row.get(3)?;
            let qualified: String = row.get(2)?;
            let id = {
                let stored: String = row.get(9)?;
                if stored.is_empty() {
                    identity::stable_id(&path, &kind, &qualified)
                } else {
                    stored
                }
            };
            lines.push(serde_json::json!({
                "record_type": "symbol",
                "id": id,
                "kind": kind,
                "name": row.get::<_, String>(1)?,
                "qualified": qualified,
                "path": path,
                "start": row.get::<_, i64>(4)?,
                "end": row.get::<_, i64>(5)?,
                "signature": row.get::<_, String>(8)?,
                "is_test": row.get::<_, i64>(7)? != 0,
                "language": identity::language(&path),
            }));
        }
        let mut calls = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,tf.path,t.qualified,t.kind,c.line,c.resolution,c.confidence
             FROM code_call c
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file
             LEFT JOIN code_symbol t ON t.id=c.target
             LEFT JOIN code_file tf ON tf.id=t.file
             WHERE f.project=? ORDER BY f.path,c.line",
        )?;
        let mut rows = calls.query([self.project])?;
        while let Some(row) = rows.next()? {
            let from_path: String = row.get(0)?;
            let from_id = identity::stable_id(
                &from_path,
                &row.get::<_, String>(2)?,
                &row.get::<_, String>(1)?,
            );
            let to_id = match row.get::<_, Option<String>>(3)? {
                Some(path) => identity::stable_id(
                    &path,
                    &row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    &row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                ),
                None => format!("unresolved:{}", row.get::<_, String>(1)?),
            };
            let resolution: Option<String> = row.get(7)?;
            let confidence: Option<f64> = row.get(8)?;
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": "CALLS",
                "line": row.get::<_, i64>(6)?,
                "resolution": resolution,
                "confidence": confidence,
                "provenance": provenance::from_resolution(resolution.as_deref(), confidence),
            }));
        }
        let mut import_edges = self.db.prepare(
            "SELECT f.path,i.module,t.path,i.line FROM code_import i
             JOIN code_file f ON f.id=i.file
             LEFT JOIN code_file t ON t.id=i.target
             WHERE f.project=? ORDER BY f.path,i.line",
        )?;
        let mut rows = import_edges.query([self.project])?;
        while let Some(row) = rows.next()? {
            let from_path: String = row.get(0)?;
            let module: String = row.get(1)?;
            let to_id = match row.get::<_, Option<String>>(2)? {
                Some(path) => format!("file:{path}"),
                None => format!("external:import:{module}"),
            };
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": format!("file:{from_path}"),
                "to_id": to_id,
                "type": "IMPORTS",
                "line": row.get::<_, i64>(3)?,
                "resolution": "import",
                "confidence": 1.0,
                "provenance": Provenance::Extracted,
            }));
        }
        Ok(lines
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n")
    }

    pub(crate) fn lookup(&self, name: &str, file: Option<&str>) -> Result<Vec<SymbolCard>> {
        ensure!(!name.is_empty() && name.len() <= 180, "invalid symbol");
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''), COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND (s.name=? OR s.qualified=?)
             ORDER BY f.path,s.first_line",
        )?;
        let mut rows = stmt.query(params![self.project, name, name])?;
        let mut found = Vec::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if file.is_some_and(|want| want != path) {
                continue;
            }
            let kind: String = row.get(3)?;
            let qualified: String = row.get(2)?;
            let stored: String = row.get(9)?;
            found.push(SymbolCard {
                id: if stored.is_empty() {
                    identity::stable_id(&path, &kind, &qualified)
                } else {
                    stored
                },
                path,
                name: row.get(1)?,
                qualified,
                kind,
                start: row.get::<_, i64>(4)? as usize,
                end: row.get::<_, i64>(5)? as usize,
                snippet: row.get(6)?,
                is_test: row.get::<_, i64>(7)? != 0,
                signature: row.get(8)?,
            });
        }
        Ok(found)
    }

    fn neighbors_of(
        &self,
        symbol: &SymbolCard,
        direction: &str,
        relation: &str,
        depth: usize,
    ) -> Result<Vec<Neighbor>> {
        let relation = relation.to_ascii_uppercase();
        if relation != "CALLS" {
            return self.edge_neighbors(symbol, direction, &relation, depth);
        }
        let mut out = Vec::new();
        let mut frontier = vec![(symbol.path.clone(), symbol.qualified.clone())];
        let mut seen = std::collections::BTreeSet::new();
        seen.insert((symbol.path.clone(), symbol.qualified.clone()));
        for _ in 0..depth.min(4) {
            let mut next = Vec::new();
            for (current_path, current) in &frontier {
                let sql = if direction == "out" {
                    "SELECT tf.path,t.name,t.qualified,t.kind,t.first_line,t.last_line,t.snippet,t.is_test,
                            COALESCE(t.signature,''),COALESCE(t.stable_id,''),c.line,c.resolution,c.confidence
                     FROM code_call c
                     JOIN code_symbol s ON s.id=c.caller
                     JOIN code_file f ON f.id=s.file
                     JOIN code_symbol t ON t.id=c.target
                     JOIN code_file tf ON tf.id=t.file
                     WHERE f.project=? AND f.path=? AND s.qualified=?"
                } else {
                    "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                            COALESCE(s.signature,''),COALESCE(s.stable_id,''),c.line,c.resolution,c.confidence
                     FROM code_call c
                     JOIN code_symbol t ON t.id=c.target
                     JOIN code_file tf ON tf.id=t.file
                     JOIN code_symbol s ON s.id=c.caller
                     JOIN code_file f ON f.id=s.file
                     WHERE tf.project=? AND tf.path=? AND t.qualified=?"
                };
                let mut stmt = self.db.prepare(sql)?;
                let mut rows = stmt.query(params![self.project, current_path, current])?;
                while let Some(row) = rows.next()? {
                    let path: String = row.get(0)?;
                    let qualified: String = row.get(2)?;
                    if !seen.insert((path.clone(), qualified.clone())) {
                        continue;
                    }
                    let kind: String = row.get(3)?;
                    let stored: String = row.get(9)?;
                    let resolution: Option<String> = row.get(11)?;
                    let confidence: Option<f64> = row.get(12)?;
                    let card = SymbolCard {
                        id: if stored.is_empty() {
                            identity::stable_id(&path, &kind, &qualified)
                        } else {
                            stored
                        },
                        path: path.clone(),
                        name: row.get(1)?,
                        qualified: qualified.clone(),
                        kind,
                        start: row.get::<_, i64>(4)? as usize,
                        end: row.get::<_, i64>(5)? as usize,
                        snippet: row.get(6)?,
                        is_test: row.get::<_, i64>(7)? != 0,
                        signature: row.get(8)?,
                    };
                    next.push((path.clone(), qualified));
                    out.push(Neighbor {
                        symbol: card,
                        direction: direction.into(),
                        relation: "CALLS".into(),
                        line: row.get::<_, i64>(10)? as usize,
                        provenance: provenance::from_resolution(resolution.as_deref(), confidence),
                        resolution,
                        confidence,
                    });
                }
            }
            if direction == "both" {
                // handled below
            }
            frontier = next;
        }
        if direction == "both" {
            let mut inbound = self.neighbors_of(symbol, "in", &relation, depth)?;
            let mut outbound = self.neighbors_of(symbol, "out", &relation, depth)?;
            inbound.append(&mut outbound);
            return Ok(inbound);
        }
        Ok(out)
    }

    fn edge_neighbors(
        &self,
        symbol: &SymbolCard,
        direction: &str,
        relation: &str,
        depth: usize,
    ) -> Result<Vec<Neighbor>> {
        if direction == "both" {
            let mut inbound = self.edge_neighbors(symbol, "in", relation, depth)?;
            inbound.extend(self.edge_neighbors(symbol, "out", relation, depth)?);
            return Ok(inbound);
        }
        let sql = if direction == "out" {
            "SELECT tf.path,t.name,t.qualified,t.kind,t.first_line,t.last_line,t.snippet,t.is_test,
                    COALESCE(t.signature,''),COALESCE(t.stable_id,''),e.line
             FROM code_edge e
             JOIN code_symbol s ON s.id=e.src
             JOIN code_file f ON f.id=s.file
             JOIN code_symbol t ON t.id=e.target
             JOIN code_file tf ON tf.id=t.file
             WHERE f.project=? AND f.path=? AND s.qualified=? AND e.kind=?"
        } else {
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''),COALESCE(s.stable_id,''),e.line
             FROM code_edge e
             JOIN code_symbol t ON t.id=e.target
             JOIN code_file tf ON tf.id=t.file
             JOIN code_symbol s ON s.id=e.src
             JOIN code_file f ON f.id=s.file
             WHERE tf.project=? AND tf.path=? AND t.qualified=? AND e.kind=?"
        };
        let mut out = Vec::new();
        let mut frontier = vec![(symbol.path.clone(), symbol.qualified.clone())];
        let mut seen = std::collections::BTreeSet::new();
        seen.insert((symbol.path.clone(), symbol.qualified.clone()));
        for _ in 0..depth.clamp(1, 4) {
            let mut next = Vec::new();
            for (current_path, current) in &frontier {
                let mut stmt = self.db.prepare(sql)?;
                let mut rows =
                    stmt.query(params![self.project, current_path, current, relation])?;
                while let Some(row) = rows.next()? {
                    let path: String = row.get(0)?;
                    let qualified: String = row.get(2)?;
                    if !seen.insert((path.clone(), qualified.clone())) {
                        continue;
                    }
                    let kind: String = row.get(3)?;
                    let stored: String = row.get(9)?;
                    next.push((path.clone(), qualified.clone()));
                    out.push(Neighbor {
                        symbol: SymbolCard {
                            id: if stored.is_empty() {
                                identity::stable_id(&path, &kind, &qualified)
                            } else {
                                stored
                            },
                            path,
                            name: row.get(1)?,
                            qualified,
                            kind,
                            start: row.get::<_, i64>(4)? as usize,
                            end: row.get::<_, i64>(5)? as usize,
                            snippet: row.get(6)?,
                            is_test: row.get::<_, i64>(7)? != 0,
                            signature: row.get(8)?,
                        },
                        direction: direction.into(),
                        relation: relation.into(),
                        line: row.get::<_, i64>(10)? as usize,
                        resolution: Some("name".into()),
                        confidence: Some(0.7),
                        provenance: Provenance::Inferred,
                    });
                }
            }
            frontier = next;
        }
        Ok(out)
    }
}
