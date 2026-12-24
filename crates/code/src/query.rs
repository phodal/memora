//! Working-tree definition, explanation, neighbor and snapshot queries.
mod profile;
mod revision;
mod snapshot;

pub(crate) use revision::{revision_card, revision_lookup, revision_neighbors};

use crate::{
    CodeIndex,
    identity::{self, STABLE_ID_VERSION},
    profile::IndexProfile,
    provenance::{self, Provenance},
};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::Serialize;
use std::{collections::BTreeMap, path::Path};

fn graph_direction(input: &str) -> Result<&'static str> {
    match input {
        "in" | "incoming" | "inbound" => Ok("in"),
        "out" | "outgoing" | "outbound" => Ok("out"),
        "both" => Ok("both"),
        _ => anyhow::bail!("expected direction in, out or both"),
    }
}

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
    /// Complete working-tree sites for a repeated call, including the primary site.
    #[serde(skip_serializing_if = "crate::single_site")]
    pub call_sites: Vec<crate::CallSite>,

    /// One-based hop from the query root on the reported traversal.
    pub depth: usize,
    /// Previous symbol on an indirect path. For inbound calls this is the callee.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub via_id: Option<String>,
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
        let direction = graph_direction(direction)?;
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

    pub fn health(&self) -> Result<HealthReport> {
        let tree = crate::tree::TrackedTree::read(self.project)?;
        self.health_for_tree(&tree)
    }

    pub(super) fn health_for_tree(&self, tree: &crate::tree::TrackedTree) -> Result<HealthReport> {
        crate::revcache::ensure(self.db)?;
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
        let flagged_percentage = failure_percentage(flagged_files, source_files);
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
                "csharp".into(),
                "php".into(),
                "bash".into(),
                "zsh".into(),
                "ruby".into(),
                "lua".into(),
                "swift".into(),
                "scala".into(),
                "dart".into(),
                "zig".into(),
                "clojure".into(),
                "clojurescript".into(),
                "r".into(),
                "objc".into(),
                "cue".into(),
                "elixir".into(),
                "erlang".into(),
                "haskell".into(),
                "ocaml".into(),
                "perl".into(),
                "julia".into(),
                "fsharp".into(),
                "groovy".into(),
                "kotlin".into(),
                "c".into(),
                "cpp".into(),
                "sql".into(),
                "cobol".into(),
                "graphql".into(),
                "protobuf".into(),
                "terraform".into(),
                "hcl".into(),
                "yaml".into(),
            ],
            inventory_only_languages: vec![
                "dockerfile".into(),
                "docker-compose".into(),
                "kustomize".into(),
                "helm".into(),
            ],
            relation_types: IndexProfile::Full
                .relation_set()
                .into_iter()
                .map(String::from)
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
                "architecture_analysis".into(),
                "architecture_wiki".into(),
                "committed_relation_path".into(),
                "committed_outline".into(),
                "caller_coverage".into(),
                "pr_overlap".into(),
                "revision_parse_cache".into(),
                "impact".into(),
                "snapshot".into(),
                "compact_snapshot_ndjson_v1".into(),
                "compact_snapshot_query".into(),
                "scip_snapshot_experimental".into(),
                "symbols".into(),
                "edges".into(),
                "committed_tree_queries".into(),
                "committed_tree_graph_cache".into(),
                "committed_tree_path_rules".into(),
                "committed_tree_syntax_only".into(),
                "working_tree_syntax_only".into(),
                "shallow_graph_exports".into(),
                "working_tree_export_path_rules".into(),
                "snapshot_structural_relations".into(),
                "near_clone_similarity".into(),
                "direct_return_value_flow".into(),
                "local_return_value_flow".into(),
                "awaited_return_value_flow".into(),
                "while_loop_transfer_flow".into(),
                "parameter_argument_flow".into(),
                "static_container_projection_flow".into(),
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

    pub(crate) fn neighbors_of(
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
        let mut out: Vec<Neighbor> = Vec::new();
        let mut frontier = vec![(
            symbol.path.clone(),
            symbol.qualified.clone(),
            symbol.id.clone(),
        )];
        let mut seen = std::collections::BTreeSet::new();
        // Stable IDs distinguish overloads sharing the same file and display name.
        let key = |path: &str, name: &str, id: &str| {
            (
                path.to_owned(),
                name.to_owned(),
                (relation == "CALLS").then(|| id.to_owned()),
            )
        };
        seen.insert(key(&symbol.path, &symbol.qualified, &symbol.id));
        for hop in 1..=depth.min(4) {
            let mut next = Vec::new();
            for (current_path, current, current_id) in &frontier {
                // Only coalesce sites belonging to this parent. Other paths to an
                // already visited node must not inherit its first predecessor.
                let mut positions = BTreeMap::<_, usize>::new();
                let sql = neighbor_sql(relation, direction);
                let mut stmt = self.db.prepare(sql)?;
                let mut rows = if relation == "CALLS" {
                    stmt.query(params![self.project, current_path, current, current_id])?
                } else {
                    stmt.query(params![self.project, current_path, current, relation])?
                };
                while let Some(row) = rows.next()? {
                    let path: String = row.get(0)?;
                    let qualified: String = row.get(2)?;
                    let kind: String = row.get(3)?;
                    let stored: String = row.get(9)?;
                    let id = if stored.is_empty() {
                        identity::stable_id(&path, &kind, &qualified)
                    } else {
                        stored
                    };
                    let key = key(&path, &qualified, &id);
                    let site = || -> Result<crate::CallSite> {
                        Ok(crate::CallSite {
                            line: row.get::<_, i64>(10)? as usize,
                            col: row.get::<_, i64>(13)? as usize,
                            resolution: row.get(11)?,
                            confidence: row.get(12)?,
                        })
                    };
                    if !seen.insert(key.clone()) {
                        if let Some(&i) = positions.get(&key) {
                            out[i].call_sites.push(site()?);
                        }
                        continue;
                    }
                    let mut call_sites = Vec::new();
                    if relation == "CALLS" {
                        positions.insert(key, out.len());
                        call_sites.push(site()?);
                    }
                    let resolution: Option<String> = row.get(11)?;
                    let confidence: Option<f64> = row.get(12)?;
                    let card = SymbolCard {
                        id,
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
                    next.push((path, qualified, card.id.clone()));
                    out.push(Neighbor {
                        call_sites,
                        depth: hop,
                        via_id: (hop > 1).then(|| current_id.clone()),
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
                call_sites: Vec::new(),
                depth: 1,
                via_id: None,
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


fn failure_percentage(failed: usize, total: usize) -> f64 {
    if total == 0 {
        0.0
    } else {
        100.0 * failed as f64 / total as f64
    }
}


fn source_warning(path: &str, code: &str, message: &str) -> HealthDiagnostic {
    HealthDiagnostic {
        code: code.into(),
        path: path.into(),
        message: message.into(),
        effect_scope: "file".into(),
    }
}

fn neighbor_sql(relation: &str, direction: &str) -> &'static str {
    if relation == "CALLS" {
        if direction == "out" {
            "SELECT tf.path,t.name,t.qualified,t.kind,t.first_line,t.last_line,t.snippet,t.is_test,
                    COALESCE(t.signature,''),COALESCE(t.stable_id,''),c.line,c.resolution,c.confidence,c.col
             FROM code_call c
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file
             JOIN code_symbol t ON t.id=c.target
             JOIN code_file tf ON tf.id=t.file
             WHERE f.project=? AND f.path=? AND s.qualified=?
               AND (s.stable_id=? OR COALESCE(s.stable_id,'')='')"
        } else {
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.snippet,s.is_test,
                    COALESCE(s.signature,''),COALESCE(s.stable_id,''),c.line,c.resolution,c.confidence,c.col
             FROM code_call c
             JOIN code_symbol t ON t.id=c.target
             JOIN code_file tf ON tf.id=t.file
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file
             WHERE tf.project=? AND tf.path=? AND t.qualified=?
               AND (t.stable_id=? OR COALESCE(t.stable_id,'')='')"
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
