//! Working-tree definition, explanation, neighbor and snapshot queries.
use crate::{
    CodeIndex,
    git::GitRepo,
    identity::{self, STABLE_ID_VERSION},
    profile::IndexProfile,
    provenance::{self, Provenance},
    revision::{RevSymbol, RevisionGraph},
    revision_cache,
};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[derive(Clone, Debug, Serialize)]
pub struct HealthReport {
    pub status: String,
    pub source_files: usize,
    pub indexed_files: usize,
    pub symbols: usize,
    pub resolved_calls: usize,
    pub unresolved_calls: usize,
    pub skipped: usize,
    pub unindexed_files: usize,
    pub parse_failed_files: usize,
    pub stale_files: usize,
    pub flagged_files: usize,
    pub flagged_percentage: f64,
    pub threshold_percentage: f64,
    pub parse_cache_entries: i64,
    pub diagnostics: Vec<HealthDiagnostic>,
}

#[derive(Clone, Debug, Serialize)]
pub struct HealthDiagnostic {
    pub code: String,
    pub path: String,
    pub message: String,
    pub effect_scope: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Capabilities {
    pub semantic_languages: Vec<String>,
    pub inventory_only_languages: Vec<String>,
    pub relation_types: Vec<String>,
    pub relation_support_by_profile: BTreeMap<String, Vec<String>>,
    pub change_types: Vec<String>,
    pub features: Vec<String>,
    pub stable_id_version: String,
}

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
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExplainResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub callers: Vec<Neighbor>,
    pub callees: Vec<Neighbor>,
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct NeighborResult {
    pub query: String,
    pub definitions: Vec<SymbolCard>,
    pub neighbors: Vec<Neighbor>,
    pub view: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

fn rate(resolved: i64, total: i64) -> f64 {
    if total == 0 {
        1.0
    } else {
        resolved as f64 / total as f64
    }
}

impl CodeIndex<'_> {
    pub fn def(&self, name: &str, file: Option<&str>) -> Result<DefResult> {
        self.refresh()?;
        Ok(DefResult {
            query: name.into(),
            definitions: self.lookup(name, file)?,
            view: "working_tree".into(),
            revision: None,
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
            view: "working_tree".into(),
            revision: None,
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
            view: "working_tree".into(),
            revision: None,
        })
    }

    /// Look up a definition in a committed revision without refreshing or
    /// reading the working-tree index.
    pub fn def_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
    ) -> Result<DefResult> {
        let graph = self.load_revision(revision)?;
        Ok(DefResult {
            query: name.into(),
            definitions: revision_lookup(&graph, name, file)?,
            view: "committed_tree".into(),
            revision: Some(graph.rev),
        })
    }

    /// Explain a symbol from a committed revision.
    pub fn explain_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
    ) -> Result<ExplainResult> {
        let graph = self.load_revision(revision)?;
        let definitions = revision_lookup(&graph, name, file)?;
        let (callers, callees) = if definitions.len() == 1 {
            (
                revision_neighbors(&graph, &definitions[0].id, "in", "CALLS", 1),
                revision_neighbors(&graph, &definitions[0].id, "out", "CALLS", 1),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        Ok(ExplainResult {
            query: name.into(),
            definitions,
            callers,
            callees,
            view: "committed_tree".into(),
            revision: Some(graph.rev),
        })
    }

    /// List neighbors from a committed revision.
    pub fn graph_neighbors_revision(
        &self,
        revision: &str,
        name: &str,
        file: Option<&str>,
        relation: &str,
        direction: &str,
        depth: usize,
    ) -> Result<NeighborResult> {
        let graph = self.load_revision(revision)?;
        let definitions = revision_lookup(&graph, name, file)?;
        let neighbors = if definitions.len() == 1 {
            revision_neighbors(
                &graph,
                &definitions[0].id,
                direction,
                relation,
                depth.max(1),
            )
        } else {
            Vec::new()
        };
        Ok(NeighborResult {
            query: name.into(),
            definitions,
            neighbors,
            view: "committed_tree".into(),
            revision: Some(graph.rev),
        })
    }

    pub(crate) fn load_revision(&self, revision: &str) -> Result<RevisionGraph> {
        let repo = GitRepo::open(self.project)?;
        RevisionGraph::load_cached(&repo, revision, Some(self.db))
    }

    pub fn snapshot_ndjson(&self) -> Result<String> {
        self.snapshot_ndjson_profile(IndexProfile::Full)
    }

    pub fn snapshot_ndjson_profile(&self, profile: IndexProfile) -> Result<String> {
        let snapshot = self.snapshot_ndjson_full()?;
        apply_profile(&snapshot, profile)
    }

    fn snapshot_ndjson_full(&self) -> Result<String> {
        self.refresh()?;
        let mut lines = Vec::new();
        let mut counts = serde_json::Map::<String, serde_json::Value>::new();
        for kind in crate::relations::RELATION_TYPES {
            counts.insert(kind.into(), serde_json::json!(0));
        }
        let (calls_total, calls_resolved): (i64, i64) = self.db.query_row(
            "SELECT count(*), COALESCE(SUM(c.target IS NOT NULL),0) FROM code_call c
             JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file
             WHERE f.project=?",
            [self.project],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let calls_unresolved = calls_total - calls_resolved;
        let resolution_rate = if calls_total == 0 {
            1.0
        } else {
            calls_resolved as f64 / calls_total as f64
        };
        let (internal_total, internal_resolved) = self.call_scope_counts(true)?;
        let (external_total, external_resolved) = self.call_scope_counts(false)?;
        lines.push(serde_json::json!({
            "record_type": "header",
            "schema_version": "1.2",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
            "view": "working_tree",
            "schema_features": [
                "relation_provenance",
                "relation_resolution",
                "partial_failures",
                "summary"
            ],
            "relation_counts": counts,
            "calls_total": calls_total,
            "calls_resolved": calls_resolved,
            "calls_unresolved": calls_unresolved,
            "resolution_rate": resolution_rate,
            "internal_calls_total": internal_total,
            "internal_calls_resolved": internal_resolved,
            "internal_resolution_rate": rate(internal_resolved, internal_total),
            "external_calls_total": external_total,
            "external_calls_resolved": external_resolved,
            "external_resolution_rate": rate(external_resolved, external_total),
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
            "SELECT f.path,s.qualified,s.kind,COALESCE(s.stable_id,''),tf.path,t.qualified,t.kind,
                    COALESCE(t.stable_id,''),c.line,c.resolution,c.confidence,c.name,c.receiver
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
            let stored_from: String = row.get(3)?;
            let from_id = if stored_from.is_empty() {
                identity::stable_id(
                    &from_path,
                    &row.get::<_, String>(2)?,
                    &row.get::<_, String>(1)?,
                )
            } else {
                stored_from
            };
            let Some(to_path) = row.get::<_, Option<String>>(4)? else {
                lines.push(serde_json::json!({
                    "record_type": "unresolved_call",
                    "from_id": from_id,
                    "name": row.get::<_, String>(11)?,
                    "receiver": row.get::<_, String>(12)?,
                    "line": row.get::<_, i64>(8)?,
                }));
                continue;
            };
            let stored_to: String = row.get(7)?;
            let to_id = if stored_to.is_empty() {
                identity::stable_id(
                    &to_path,
                    &row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    &row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                )
            } else {
                stored_to
            };
            let resolution: Option<String> = row.get(9)?;
            let confidence: Option<f64> = row.get(10)?;
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": "CALLS",
                "line": row.get::<_, i64>(8)?,
                "resolution": resolution,
                "confidence": confidence,
                "provenance": provenance::from_resolution(resolution.as_deref(), confidence),
            }));
            let next = counts.get("CALLS").and_then(|v| v.as_u64()).unwrap_or(0) + 1;
            counts.insert("CALLS".into(), serde_json::json!(next));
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
            let next = counts.get("IMPORTS").and_then(|v| v.as_u64()).unwrap_or(0) + 1;
            counts.insert("IMPORTS".into(), serde_json::json!(next));
        }
        let mut rels = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,tf.path,t.qualified,t.kind,c.line,c.kind,c.resolution,c.confidence,c.name
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             JOIN code_file f ON f.id=s.file
             LEFT JOIN code_symbol t ON t.id=c.target
             LEFT JOIN code_file tf ON tf.id=t.file
             WHERE f.project=? ORDER BY f.path,c.line,c.kind",
        )?;
        let mut seen_external = std::collections::BTreeSet::new();
        let mut rows = rels.query([self.project])?;
        while let Some(row) = rows.next()? {
            let from_path: String = row.get(0)?;
            let from_id = identity::stable_id(
                &from_path,
                &row.get::<_, String>(2)?,
                &row.get::<_, String>(1)?,
            );
            let kind: String = row.get(7)?;
            let name: String = row.get(10)?;
            let external = crate::relations::external_descriptor(&kind, &name);
            let to_id = if let Some((id, _, _)) = &external {
                id.clone()
            } else {
                match row.get::<_, Option<String>>(3)? {
                    Some(path) => identity::stable_id(
                        &path,
                        &row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        &row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    ),
                    None => format!("unresolved:{}", row.get::<_, String>(10)?),
                }
            };
            if let Some((id, external_kind, value)) = external
                && seen_external.insert(id.clone())
            {
                lines.push(serde_json::json!({
                    "record_type": "external",
                    "id": id,
                    "kind": external_kind,
                    "value": value,
                }));
            }
            let resolution: Option<String> = row.get(8)?;
            let confidence: Option<f64> = row.get(9)?;
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": kind,
                "line": row.get::<_, i64>(6)?,
                "resolution": resolution,
                "confidence": confidence,
                "provenance": provenance::from_resolution(resolution.as_deref(), confidence),
            }));
            let next = counts.get(&kind).and_then(|v| v.as_u64()).unwrap_or(0) + 1;
            counts.insert(kind, serde_json::json!(next));
        }
        let mut routes = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,s.first_line,COALESCE(s.stable_id,''),e.route
             FROM code_endpoint e
             JOIN code_symbol s ON s.id=e.wrapper
             JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.first_line,e.route",
        )?;
        let mut rows = routes.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let qualified: String = row.get(1)?;
            let kind: String = row.get(2)?;
            let stored: String = row.get(4)?;
            let from_id = if stored.is_empty() {
                identity::stable_id(&path, &kind, &qualified)
            } else {
                stored
            };
            let route: String = row.get(5)?;
            let to_id = format!("external:route:{route}");
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": "HANDLES_ROUTE",
                "line": row.get::<_, i64>(3)?,
                "resolution": "pattern",
                "confidence": 0.7,
                "provenance": provenance::http_route(),
            }));
            let next = counts
                .get("HANDLES_ROUTE")
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
                + 1;
            counts.insert("HANDLES_ROUTE".into(), serde_json::json!(next));
            lines.push(serde_json::json!({
                "record_type": "external",
                "id": to_id,
                "kind": "route",
                "value": route,
            }));
        }
        self.append_cochange_edges(&mut lines, &mut counts, "HEAD", self.project)?;
        if let Some(header) = lines.first_mut() {
            header["relation_counts"] = serde_json::Value::Object(counts.clone());
        }
        let health = self.health()?;
        let warning_values = health
            .diagnostics
            .iter()
            .map(|diagnostic| {
                serde_json::json!({
                    "code": diagnostic.code,
                    "path": diagnostic.path,
                    "message": diagnostic.message,
                    "effect_scope": diagnostic.effect_scope,
                })
            })
            .collect::<Vec<_>>();
        if let Some(header) = lines.first_mut() {
            header["warnings"] = serde_json::Value::Array(warning_values.clone());
            header["partial_failures"] = serde_json::json!(health.parse_failed_files);
        }
        let files = self.db.query_row(
            "SELECT count(*) FROM code_file WHERE project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )?;
        let symbols = self.db.query_row(
            "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )?;
        lines.push(serde_json::json!({
            "record_type": "summary",
            "schema_version": "1.2",
            "files": files,
            "symbols": symbols,
            "relations": counts,
            "warnings": warning_values,
            "partial_failures": health.parse_failed_files,
            "completeness": {
                "status": health.status,
                "source_files": health.source_files,
                "indexed_files": health.indexed_files,
                "flagged_files": health.flagged_files,
                "flagged_percentage": health.flagged_percentage,
                "threshold_percentage": health.threshold_percentage,
            },
        }));
        Ok(lines
            .into_iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n")
    }

    pub fn snapshot_revision_ndjson(&self, revision: &str) -> Result<String> {
        self.snapshot_revision_ndjson_profile(revision, IndexProfile::Full)
    }

    pub fn snapshot_revision_ndjson_profile(
        &self,
        revision: &str,
        profile: IndexProfile,
    ) -> Result<String> {
        let repo = GitRepo::open(self.project)?;
        let revision = repo.resolve(revision)?;
        let paths = repo.source_files(&revision)?;
        let history = repo
            .history(&revision, 256)?
            .into_iter()
            .map(|commit| commit.id)
            .collect::<Vec<_>>()
            .join("\n");
        let key = revision_cache::Key::new(
            &repo,
            &revision,
            "snapshot",
            profile.as_str(),
            &paths,
            b"snapshot-policy-v1",
            history.as_bytes(),
        )?;
        if let Some(snapshot) = revision_cache::load_snapshot(self.db, &key)? {
            return Ok(snapshot);
        }
        let snapshot = apply_profile(&self.snapshot_revision_ndjson_full(&revision)?, profile)?;
        revision_cache::store_snapshot(self.db, &key, &snapshot)?;
        Ok(snapshot)
    }

    fn snapshot_revision_ndjson_full(&self, revision: &str) -> Result<String> {
        let repo = GitRepo::open(self.project)?;
        let graph = RevisionGraph::load_cached(&repo, revision, Some(self.db))?;
        let mut counts = serde_json::Map::<String, serde_json::Value>::new();
        for relation in &graph.relations {
            let next = counts
                .get(&relation.kind)
                .and_then(|value| value.as_u64())
                .unwrap_or(0)
                + 1;
            counts.insert(relation.kind.clone(), serde_json::json!(next));
        }
        let mut lines = vec![serde_json::json!({
            "record_type": "header",
            "schema_version": "1.2",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
            "view": "committed_tree",
            "revision": graph.rev,
            "tree": graph.tree,
            "schema_features": [
                "relation_provenance",
                "relation_resolution",
                "summary"
            ],
            "relation_counts": counts.clone(),
            "warnings": [],
            "partial_failures": 0,
        })];
        for (path, digest) in &graph.files {
            lines.push(serde_json::json!({
                "record_type": "file",
                "id": format!("file:{path}"),
                "path": path,
                "digest": digest,
                "language": identity::language(path),
            }));
        }
        let paths = graph
            .files
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        self.append_cochange_edges_with_paths(&mut lines, &mut counts, &graph.rev, &paths)?;
        for external in &graph.externals {
            let (kind, value) = if let Some(value) = external.strip_prefix("route:") {
                ("route", value)
            } else if let Some((kind, value)) = external.split_once(':')
                && matches!(
                    kind,
                    "http"
                        | "channel"
                        | "tool"
                        | "grpc"
                        | "graphql"
                        | "trpc"
                        | "config"
                        | "resource"
                )
            {
                (kind, value)
            } else {
                ("import", external.as_str())
            };
            lines.push(serde_json::json!({
                "record_type": "external",
                "id": format!("external:{kind}:{value}"),
                "kind": kind,
                "value": value,
            }));
        }
        for symbol in &graph.symbols {
            lines.push(serde_json::json!({
                "record_type": "symbol",
                "id": symbol.id,
                "kind": symbol.kind,
                "name": symbol.name,
                "qualified": symbol.qualified,
                "path": symbol.path,
                "start": symbol.start,
                "end": symbol.end,
                "signature": symbol.signature,
                "body_hash": symbol.body_hash,
                "is_test": symbol.is_test,
                "language": symbol.language,
            }));
        }
        for relation in &graph.relations {
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": relation.from_id,
                "to_id": relation.to_id,
                "type": relation.kind,
                "line": relation.line,
                "resolution": relation.resolution,
                "confidence": relation.confidence,
                "provenance": relation.provenance,
            }));
        }
        lines.push(serde_json::json!({
            "record_type": "summary",
            "schema_version": "1.2",
            "files": graph.files.len(),
            "symbols": graph.symbols.len(),
            "relations": counts,
            "warnings": [],
            "partial_failures": 0,
            "completeness": {
                "status": "ok",
                "source_files": graph.files.len(),
                "indexed_files": graph.files.len(),
                "flagged_files": 0,
                "flagged_percentage": 0.0,
                "threshold_percentage": 5.0,
            },
        }));
        Ok(lines
            .into_iter()
            .map(|value| value.to_string())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n")
    }

    pub fn symbols_ndjson(&self, file: Option<&str>) -> Result<String> {
        self.symbols_ndjson_profile(file, IndexProfile::Full)
    }

    pub fn symbols_ndjson_profile(
        &self,
        file: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        if profile != IndexProfile::Full {
            return filter_snapshot_records(&self.snapshot_ndjson_profile(profile)?, |record| {
                record.get("record_type").and_then(|value| value.as_str()) == Some("symbol")
                    && file.is_none_or(|path| {
                        record.get("path").and_then(|value| value.as_str()) == Some(path)
                    })
            });
        }
        self.symbols_ndjson_full(file)
    }

    fn symbols_ndjson_full(&self, file: Option<&str>) -> Result<String> {
        self.refresh()?;
        let mut lines = Vec::new();
        let mut symbols = self.db.prepare(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''), COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? ORDER BY f.path,s.first_line,s.qualified",
        )?;
        let mut rows = symbols.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if file.is_some_and(|want| want != path) {
                continue;
            }
            let kind: String = row.get(3)?;
            let qualified: String = row.get(2)?;
            let stored: String = row.get(9)?;
            let id = if stored.is_empty() {
                identity::stable_id(&path, &kind, &qualified)
            } else {
                stored
            };
            lines.push(
                serde_json::json!({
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
                })
                .to_string(),
            );
        }
        if lines.is_empty() {
            return Ok(String::new());
        }
        Ok(lines.join("\n") + "\n")
    }

    pub fn symbols_revision_ndjson(&self, revision: &str, file: Option<&str>) -> Result<String> {
        self.symbols_revision_ndjson_profile(revision, file, IndexProfile::Full)
    }

    pub fn symbols_revision_ndjson_profile(
        &self,
        revision: &str,
        file: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        filter_snapshot_records(
            &self.snapshot_revision_ndjson_profile(revision, profile)?,
            |record| {
                record.get("record_type").and_then(|value| value.as_str()) == Some("symbol")
                    && file.is_none_or(|path| {
                        record.get("path").and_then(|value| value.as_str()) == Some(path)
                    })
            },
        )
    }

    pub fn edges_ndjson(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        self.edges_ndjson_profile(from, to, relation, IndexProfile::Full)
    }

    pub fn edges_ndjson_profile(
        &self,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        let snapshot = self.snapshot_ndjson_profile(profile)?;
        let mut lines = Vec::new();
        for line in snapshot.lines() {
            let record: serde_json::Value = serde_json::from_str(line)?;
            if record.get("record_type").and_then(|v| v.as_str()) != Some("relation") {
                continue;
            }
            if relation
                .is_some_and(|want| record.get("type").and_then(|v| v.as_str()) != Some(want))
            {
                continue;
            }
            if from.is_some_and(|want| record.get("from_id").and_then(|v| v.as_str()) != Some(want))
            {
                continue;
            }
            if to.is_some_and(|want| record.get("to_id").and_then(|v| v.as_str()) != Some(want)) {
                continue;
            }
            lines.push(record.to_string());
        }
        if lines.is_empty() {
            return Ok(String::new());
        }
        Ok(lines.join("\n") + "\n")
    }

    pub fn edges_revision_ndjson(
        &self,
        revision: &str,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
    ) -> Result<String> {
        self.edges_revision_ndjson_profile(revision, from, to, relation, IndexProfile::Full)
    }

    pub fn edges_revision_ndjson_profile(
        &self,
        revision: &str,
        from: Option<&str>,
        to: Option<&str>,
        relation: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        filter_snapshot_records(
            &self.snapshot_revision_ndjson_profile(revision, profile)?,
            |record| {
                record.get("record_type").and_then(|value| value.as_str()) == Some("relation")
                    && relation.is_none_or(|want| {
                        record.get("type").and_then(|value| value.as_str()) == Some(want)
                    })
                    && from.is_none_or(|want| {
                        record.get("from_id").and_then(|value| value.as_str()) == Some(want)
                    })
                    && to.is_none_or(|want| {
                        record.get("to_id").and_then(|value| value.as_str()) == Some(want)
                    })
            },
        )
    }

    pub fn health(&self) -> Result<HealthReport> {
        crate::revcache::ensure(self.db)?;
        let tree = crate::tree::TrackedTree::read(self.project)?;
        let mut indexed = BTreeMap::new();
        let mut files = self
            .db
            .prepare("SELECT path,digest FROM code_file WHERE project=?")?;
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            indexed.insert(row.get::<_, String>(0)?, row.get::<_, String>(1)?);
        }
        let symbols = self.db.query_row(
            "SELECT count(*) FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=?",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let resolved_calls = self.db.query_row(
            "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.target IS NOT NULL",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let unresolved_calls = self.db.query_row(
            "SELECT count(*) FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.target IS NULL",
            [self.project],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let root = Path::new(self.project);
        let mut source_files = 0usize;
        let mut unindexed_files = 0usize;
        let mut parse_failed_files = 0usize;
        let mut stale_files = 0usize;
        let mut diagnostics = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (path, _) in &tree.files {
            if !crate::parse::supports(Path::new(path)) {
                continue;
            }
            source_files += 1;
            seen.insert(path.clone());
            let Some(src) = crate::read(root, path)? else {
                parse_failed_files += 1;
                diagnostics.push(HealthDiagnostic {
                    code: "W_SOURCE_UNREADABLE".into(),
                    path: path.clone(),
                    message: "source file could not be read".into(),
                    effect_scope: "file".into(),
                });
                continue;
            };
            match indexed.get(path) {
                None => {
                    if crate::parse::extract_path(Path::new(path), &src).is_err() {
                        parse_failed_files += 1;
                        diagnostics.push(HealthDiagnostic {
                            code: "W_PARSE_FAILED".into(),
                            path: path.clone(),
                            message: "source parsing failed".into(),
                            effect_scope: "file".into(),
                        });
                    } else {
                        unindexed_files += 1;
                        diagnostics.push(HealthDiagnostic {
                            code: "W_INDEX_MISSING".into(),
                            path: path.clone(),
                            message: "source file is eligible but not indexed".into(),
                            effect_scope: "file".into(),
                        });
                    }
                }
                Some(digest) if digest != &crate::digest(&src) => {
                    stale_files += 1;
                    diagnostics.push(HealthDiagnostic {
                        code: "W_INDEX_STALE".into(),
                        path: path.clone(),
                        message: "indexed digest differs from the working-tree source".into(),
                        effect_scope: "file".into(),
                    });
                }
                Some(_) => {}
            }
        }
        for path in indexed.keys() {
            if !seen.contains(path) && crate::parse::supports(Path::new(path)) {
                stale_files += 1;
                diagnostics.push(HealthDiagnostic {
                    code: "W_INDEX_ORPHANED".into(),
                    path: path.clone(),
                    message: "indexed source file is absent from the working tree".into(),
                    effect_scope: "file".into(),
                });
            }
        }
        let indexed_files = indexed
            .keys()
            .filter(|path| crate::parse::supports(Path::new(path)))
            .count();
        let flagged_files = unindexed_files + parse_failed_files + stale_files;
        let flagged_percentage = if source_files == 0 {
            0.0
        } else {
            100.0 * flagged_files as f64 / source_files as f64
        };
        let status = if (source_files > 0 && symbols == 0) || flagged_percentage >= 5.0 {
            "degraded"
        } else {
            "ok"
        };
        Ok(HealthReport {
            status: status.into(),
            source_files,
            indexed_files,
            symbols,
            resolved_calls,
            unresolved_calls,
            skipped: tree.skipped,
            unindexed_files,
            parse_failed_files,
            stale_files,
            flagged_files,
            flagged_percentage,
            threshold_percentage: 5.0,
            parse_cache_entries: crate::revcache::entries(self.db)?,
            diagnostics,
        })
    }

    fn append_cochange_edges(
        &self,
        lines: &mut Vec<serde_json::Value>,
        counts: &mut serde_json::Map<String, serde_json::Value>,
        revision: &str,
        project: &str,
    ) -> Result<()> {
        let mut stmt = self
            .db
            .prepare("SELECT path FROM code_file WHERE project=? ORDER BY path")?;
        let paths = stmt
            .query_map([project], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
        self.append_cochange_edges_with_paths(lines, counts, revision, &paths)
    }

    fn append_cochange_edges_with_paths(
        &self,
        lines: &mut Vec<serde_json::Value>,
        counts: &mut serde_json::Map<String, serde_json::Value>,
        revision: &str,
        paths: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        let repo = GitRepo::open(self.project)?;
        if repo.resolve(revision).is_err() {
            return Ok(());
        }
        for (left, right, count) in repo.cochange_pairs(revision, paths, 128)? {
            lines.push(serde_json::json!({
                "record_type": "relation",
                "from_id": format!("file:{left}"),
                "to_id": format!("file:{right}"),
                "type": "FILE_CHANGES_WITH",
                "line": 0,
                "resolution": "history",
                "confidence": (count as f64 / 4.0).min(1.0),
                "count": count,
                "provenance": provenance::cochange(),
            }));
            let next = counts
                .get("FILE_CHANGES_WITH")
                .and_then(|value| value.as_u64())
                .unwrap_or(0)
                + 1;
            counts.insert("FILE_CHANGES_WITH".into(), serde_json::json!(next));
        }
        Ok(())
    }

    pub fn capabilities() -> Capabilities {
        let relation_support_by_profile = [
            IndexProfile::Full,
            IndexProfile::Fast,
            IndexProfile::SyntaxOnly,
        ]
        .into_iter()
        .map(|profile| {
            (
                profile.as_str().into(),
                profile
                    .relation_set()
                    .into_iter()
                    .map(String::from)
                    .collect(),
            )
        })
        .collect();
        Capabilities {
            semantic_languages: vec![
                "rust".into(),
                "python".into(),
                "javascript".into(),
                "typescript".into(),
                "go".into(),
                "java".into(),
                "kotlin".into(),
                "c".into(),
                "cpp".into(),
            ],
            inventory_only_languages: vec![
                "terraform".into(),
                "hcl".into(),
                "yaml".into(),
                "dockerfile".into(),
                "docker-compose".into(),
                "kustomize".into(),
                "helm".into(),
            ],
            relation_types: crate::relations::RELATION_TYPES
                .iter()
                .map(|kind| (*kind).into())
                .collect(),
            relation_support_by_profile,
            change_types: vec![
                "added".into(),
                "removed".into(),
                "renamed".into(),
                "moved".into(),
                "signature_changed".into(),
                "body_changed".into(),
            ],
            features: vec![
                "semantic_diff".into(),
                "revision_parse_cache".into(),
                "impact".into(),
                "snapshot".into(),
                "symbols".into(),
                "edges".into(),
                "committed_tree_queries".into(),
                "health".into(),
                "iac_resources".into(),
                "resource_dependencies".into(),
            ],
            stable_id_version: STABLE_ID_VERSION.into(),
        }
    }

    fn call_scope_counts(&self, internal: bool) -> Result<(i64, i64)> {
        let mut types = std::collections::BTreeSet::new();
        let mut functions = std::collections::BTreeSet::new();
        let mut stmt = self.db.prepare(
            "SELECT s.name, s.qualified, s.kind FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE f.project=?",
        )?;
        let mut rows = stmt.query([self.project])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let qualified: String = row.get(1)?;
            let kind: String = row.get(2)?;
            if matches!(kind.as_str(), "type" | "interface" | "enum" | "alias") {
                types.insert(name.clone());
            }
            if kind == "function" {
                if let Some((owner, _)) = qualified.rsplit_once("::") {
                    types.insert(owner.split('<').next().unwrap_or(owner).to_string());
                } else {
                    functions.insert(name);
                }
            }
        }
        let mut total = 0;
        let mut resolved = 0;
        let mut calls = self.db.prepare(
            "SELECT c.name, c.receiver, COALESCE(c.inferred_type,''), c.target
             FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=?",
        )?;
        let mut rows = calls.query([self.project])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let receiver: String = row.get(1)?;
            let inferred: String = row.get(2)?;
            let target: Option<i64> = row.get(3)?;
            let tip = if inferred.is_empty() {
                receiver.as_str()
            } else {
                inferred.as_str()
            };
            let tip = tip
                .split('<')
                .next()
                .unwrap_or(tip)
                .rsplit("::")
                .next()
                .unwrap_or(tip);
            let is_internal = types.contains(tip)
                || matches!(tip, "self" | "Self" | "this")
                || (receiver.is_empty() && functions.contains(&name));
            if is_internal == internal {
                total += 1;
                if target.is_some() {
                    resolved += 1;
                }
            }
        }
        Ok((total, resolved))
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
        let relation = crate::relations::normalize(relation);
        if !crate::relations::known(&relation) {
            return Ok(Vec::new());
        }
        if direction == "both" {
            let mut inbound = self.neighbors_of(symbol, "in", &relation, depth)?;
            let mut outbound = self.neighbors_of(symbol, "out", &relation, depth)?;
            inbound.append(&mut outbound);
            return Ok(inbound);
        }
        let kinds: Vec<&str> = if relation == "ALL" {
            vec![
                "CALLS",
                "IMPORTS",
                "USES_TYPE",
                "PARAM_TYPE",
                "RETURNS_TYPE",
                "IMPLEMENTS",
                "EXTENDS",
                "INHERITS",
                "OVERRIDES",
                "READS_FIELD",
                "WRITES_FIELD",
                "ACCESSES",
                "CONSTRUCTS",
                "ASYNC_CALLS",
                "DATA_FLOWS",
                "HTTP_CALLS",
                "EMITS",
                "LISTENS_ON",
                "HANDLES_TOOL",
                "HANDLES_GRPC",
                "HANDLES_GRAPHQL",
                "HANDLES_TRPC",
                "CONFIGURES",
                "RESOURCE_DEPENDS_ON",
                "SIMILAR_TO",
                "TESTS",
            ]
        } else {
            vec![relation.as_str()]
        };
        let mut out = Vec::new();
        for kind in kinds {
            out.extend(self.neighbors_kind(symbol, direction, kind, depth)?);
        }
        Ok(out)
    }

    fn neighbors_kind(
        &self,
        symbol: &SymbolCard,
        direction: &str,
        relation: &str,
        depth: usize,
    ) -> Result<Vec<Neighbor>> {
        if relation == "IMPORTS" {
            return self.import_neighbors(symbol, direction);
        }
        let mut out = Vec::new();
        let mut frontier = vec![(symbol.path.clone(), symbol.qualified.clone())];
        let mut seen = std::collections::BTreeSet::new();
        seen.insert((symbol.path.clone(), symbol.qualified.clone()));
        for _ in 0..depth.min(4) {
            let mut next = Vec::new();
            for (current_path, current) in &frontier {
                let sql = neighbor_sql(relation, direction);
                let mut stmt = self.db.prepare(sql)?;
                let mut rows = if relation == "CALLS" {
                    stmt.query(params![self.project, current_path, current])?
                } else {
                    stmt.query(params![self.project, current_path, current, relation])?
                };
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
                        relation: relation.into(),
                        line: row.get::<_, i64>(10)? as usize,
                        provenance: provenance::from_resolution(resolution.as_deref(), confidence),
                        resolution,
                        confidence,
                    });
                }
            }
            frontier = next;
        }
        Ok(out)
    }

    fn import_neighbors(&self, symbol: &SymbolCard, direction: &str) -> Result<Vec<Neighbor>> {
        let sql = if direction == "out" {
            "SELECT COALESCE(t.path, i.module), i.local, i.module, i.line
             FROM code_import i
             JOIN code_file f ON f.id=i.file
             LEFT JOIN code_file t ON t.id=i.target
             WHERE f.project=? AND f.path=?"
        } else {
            "SELECT f.path, i.local, i.module, i.line
             FROM code_import i
             JOIN code_file f ON f.id=i.file
             JOIN code_file t ON t.id=i.target
             WHERE t.project=? AND t.path=?"
        };
        let mut stmt = self.db.prepare(sql)?;
        let mut rows = stmt.query(params![self.project, symbol.path])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            out.push(Neighbor {
                symbol: SymbolCard {
                    id: format!("file:{path}"),
                    path: path.clone(),
                    name: row.get(1)?,
                    qualified: path,
                    kind: "file".into(),
                    start: 1,
                    end: 1,
                    signature: String::new(),
                    is_test: false,
                    snippet: String::new(),
                },
                direction: direction.into(),
                relation: "IMPORTS".into(),
                line: row.get::<_, i64>(3)? as usize,
                resolution: Some("import".into()),
                confidence: Some(1.0),
                provenance: Provenance::Extracted,
            });
        }
        Ok(out)
    }
}

pub(crate) fn revision_card(symbol: &RevSymbol) -> SymbolCard {
    SymbolCard {
        id: symbol.id.clone(),
        path: symbol.path.clone(),
        name: symbol.name.clone(),
        qualified: symbol.qualified.clone(),
        kind: symbol.kind.clone(),
        start: symbol.start,
        end: symbol.end,
        signature: symbol.signature.clone(),
        is_test: symbol.is_test,
        // RevisionGraph deliberately keeps parse products compact. A caller
        // can request the source through snapshot/symbol records when it needs
        // the full body, while definition cards still preserve stable identity
        // and declaration coordinates.
        snippet: String::new(),
    }
}

fn revision_endpoint(graph: &RevisionGraph, id: &str) -> Option<SymbolCard> {
    if let Some(symbol) = graph.symbol(id) {
        return Some(revision_card(symbol));
    }
    if let Some(path) = id.strip_prefix("file:") {
        return Some(SymbolCard {
            id: id.to_owned(),
            path: path.to_owned(),
            name: path.to_owned(),
            qualified: path.to_owned(),
            kind: "file".into(),
            start: 1,
            end: 1,
            signature: String::new(),
            is_test: false,
            snippet: String::new(),
        });
    }
    if id.starts_with("external:") {
        let value = id.trim_start_matches("external:");
        return Some(SymbolCard {
            id: id.to_owned(),
            path: String::new(),
            name: value.to_owned(),
            qualified: id.to_owned(),
            kind: "external".into(),
            start: 1,
            end: 1,
            signature: String::new(),
            is_test: false,
            snippet: String::new(),
        });
    }
    None
}

pub(crate) fn revision_lookup(
    graph: &RevisionGraph,
    name: &str,
    file: Option<&str>,
) -> Result<Vec<SymbolCard>> {
    ensure!(!name.is_empty() && name.len() <= 180, "invalid symbol");
    let mut found = graph
        .symbols
        .iter()
        .filter(|symbol| {
            (symbol.name == name || symbol.qualified == name)
                && file.is_none_or(|path| path == symbol.path)
        })
        .map(revision_card)
        .collect::<Vec<_>>();
    found.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then(left.start.cmp(&right.start))
            .then(left.qualified.cmp(&right.qualified))
    });
    Ok(found)
}

pub(crate) fn revision_neighbors(
    graph: &RevisionGraph,
    root: &str,
    direction: &str,
    relation: &str,
    depth: usize,
) -> Vec<Neighbor> {
    let relation = crate::relations::normalize(relation);
    if !crate::relations::known(&relation) {
        return Vec::new();
    }
    if direction == "both" {
        let mut inbound = revision_neighbors(graph, root, "in", &relation, depth);
        let mut outbound = revision_neighbors(graph, root, "out", &relation, depth);
        inbound.append(&mut outbound);
        return inbound;
    }
    let kinds: Vec<&str> = if relation == "ALL" {
        crate::relations::RELATION_TYPES.to_vec()
    } else {
        vec![relation.as_str()]
    };
    let initial = if relation == "IMPORTS" {
        graph
            .symbol(root)
            .map(|symbol| format!("file:{}", symbol.path))
            .unwrap_or_else(|| root.to_owned())
    } else {
        root.to_owned()
    };
    let mut frontier = vec![initial.clone()];
    let mut seen = BTreeSet::from([(initial, String::new())]);
    let mut output = Vec::new();
    for _ in 0..depth.min(4) {
        let mut next = Vec::new();
        for current in &frontier {
            for edge in &graph.relations {
                if !kinds.contains(&edge.kind.as_str()) {
                    continue;
                }
                let target = if direction == "out" {
                    if edge.from_id != *current {
                        continue;
                    }
                    &edge.to_id
                } else {
                    if edge.to_id != *current {
                        continue;
                    }
                    &edge.from_id
                };
                if !seen.insert((target.clone(), edge.kind.clone())) {
                    continue;
                }
                let Some(symbol) = revision_endpoint(graph, target) else {
                    continue;
                };
                next.push(target.clone());
                output.push(Neighbor {
                    symbol,
                    direction: direction.into(),
                    relation: edge.kind.clone(),
                    line: edge.line,
                    resolution: Some(edge.resolution.clone()),
                    confidence: Some(edge.confidence),
                    provenance: edge.provenance,
                });
            }
        }
        frontier = next;
        if frontier.is_empty() {
            break;
        }
    }
    output
}

fn apply_profile(snapshot: &str, profile: IndexProfile) -> Result<String> {
    let allowed = profile.relation_set();
    let mut values = Vec::new();
    let mut relation_counts = serde_json::Map::new();
    let mut referenced_external = BTreeSet::new();
    for line in snapshot.lines() {
        let mut record: serde_json::Value = serde_json::from_str(line)?;
        match record.get("record_type").and_then(|value| value.as_str()) {
            Some("relation") => {
                let Some(kind) = record.get("type").and_then(|value| value.as_str()) else {
                    continue;
                };
                if !allowed.contains(&kind) {
                    continue;
                }
                if profile == IndexProfile::Fast && kind == "CALLS" && !fast_call_allowed(&record) {
                    continue;
                }
                if let Some(target) = record.get("to_id").and_then(|value| value.as_str())
                    && target.starts_with("external:")
                {
                    referenced_external.insert(target.to_owned());
                }
                let count = relation_counts
                    .get(kind)
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0)
                    + 1;
                relation_counts.insert(kind.to_owned(), serde_json::json!(count));
                if profile == IndexProfile::Fast
                    && let Some(object) = record.as_object_mut()
                {
                    object.remove("resolution");
                    object.remove("confidence");
                    object.remove("provenance");
                }
                values.push(record);
            }
            Some("unresolved_call") if profile == IndexProfile::SyntaxOnly => {}
            Some("header") | Some("summary") => values.push(record),
            Some("external") => {
                values.push(record);
            }
            _ => values.push(record),
        }
    }
    values.retain(|value| {
        value.get("record_type").and_then(|item| item.as_str()) != Some("external")
            || value
                .get("id")
                .and_then(|item| item.as_str())
                .is_some_and(|id| referenced_external.contains(id))
    });
    let relation_set = allowed
        .iter()
        .map(|kind| serde_json::Value::String((*kind).into()))
        .collect::<Vec<_>>();
    let skipped = profile
        .skipped_relation_families()
        .into_iter()
        .map(serde_json::Value::String)
        .collect::<Vec<_>>();
    for value in &mut values {
        let record_type = value
            .get("record_type")
            .and_then(|item| item.as_str())
            .unwrap_or_default()
            .to_owned();
        if record_type == "header" || record_type == "summary" {
            value["profile"] = serde_json::json!(profile.as_str());
            value["profile_limits"] = profile_limits(profile);
            value["relation_set"] = serde_json::Value::Array(relation_set.clone());
            value["skipped_relation_families"] = serde_json::Value::Array(skipped.clone());
            if let Some(features) = value.get_mut("schema_features")
                && let Some(items) = features.as_array_mut()
                && !items.iter().any(|item| item == "index_profile")
            {
                items.push(serde_json::json!("index_profile"));
            }
            if record_type == "header" {
                value["relation_counts"] = serde_json::Value::Object(relation_counts.clone());
                if profile == IndexProfile::Fast {
                    let calls = relation_counts
                        .get("CALLS")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!(0));
                    value["calls_total"] = calls.clone();
                    value["calls_resolved"] = calls;
                    value["calls_unresolved"] = serde_json::json!(0);
                    value["resolution_rate"] = serde_json::json!(1.0);
                } else if profile == IndexProfile::SyntaxOnly {
                    for key in [
                        "calls_total",
                        "calls_resolved",
                        "calls_unresolved",
                        "internal_calls_total",
                        "internal_calls_resolved",
                        "external_calls_total",
                        "external_calls_resolved",
                    ] {
                        value[key] = serde_json::json!(0);
                    }
                    value["resolution_rate"] = serde_json::json!(1.0);
                    value["internal_resolution_rate"] = serde_json::json!(1.0);
                    value["external_resolution_rate"] = serde_json::json!(1.0);
                }
            } else {
                value["relations"] = serde_json::Value::Object(relation_counts.clone());
            }
        }
    }
    Ok(values
        .into_iter()
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n")
}

fn fast_call_allowed(record: &serde_json::Value) -> bool {
    let resolution = record
        .get("resolution")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
    let confidence = record
        .get("confidence")
        .and_then(|value| value.as_f64())
        .unwrap_or_default();
    matches!(
        resolution,
        "path_dependency"
            | "explicit_import"
            | "qualified_name"
            | "local_scope"
            | "imported_impl"
            | "resolved"
            | "call"
    ) && confidence >= 0.85
}

fn profile_limits(profile: IndexProfile) -> serde_json::Value {
    match profile {
        IndexProfile::Full => serde_json::json!({
            "evidence": "full",
            "call_resolution": "full",
        }),
        IndexProfile::Fast => serde_json::json!({
            "evidence": "omitted",
            "call_resolution": "shallow",
        }),
        IndexProfile::SyntaxOnly => serde_json::json!({
            "evidence": "none",
            "call_resolution": "none",
        }),
    }
}

fn filter_snapshot_records(
    snapshot: &str,
    mut keep: impl FnMut(&serde_json::Value) -> bool,
) -> Result<String> {
    let mut lines = Vec::new();
    for line in snapshot.lines() {
        let record: serde_json::Value = serde_json::from_str(line)?;
        if keep(&record) {
            lines.push(record.to_string());
        }
    }
    if lines.is_empty() {
        return Ok(String::new());
    }
    Ok(lines.join("\n") + "\n")
}

fn neighbor_sql(relation: &str, direction: &str) -> &'static str {
    if relation == "CALLS" {
        if direction == "out" {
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
        }
    } else if direction == "out" {
        "SELECT tf.path,t.name,t.qualified,t.kind,t.first_line,t.last_line,t.snippet,t.is_test,
                COALESCE(t.signature,''),COALESCE(t.stable_id,''),c.line,c.resolution,c.confidence
         FROM code_rel c
         JOIN code_symbol s ON s.id=c.src
         JOIN code_file f ON f.id=s.file
         JOIN code_symbol t ON t.id=c.target
         JOIN code_file tf ON tf.id=t.file
         WHERE f.project=? AND f.path=? AND s.qualified=? AND c.kind=?"
    } else {
        "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                COALESCE(s.signature,''),COALESCE(s.stable_id,''),c.line,c.resolution,c.confidence
         FROM code_rel c
         JOIN code_symbol t ON t.id=c.target
         JOIN code_file tf ON tf.id=t.file
         JOIN code_symbol s ON s.id=c.src
         JOIN code_file f ON f.id=s.file
         WHERE tf.project=? AND tf.path=? AND t.qualified=? AND c.kind=?"
    }
}
