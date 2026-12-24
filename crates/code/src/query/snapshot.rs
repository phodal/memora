//! Working-tree and revision NDJSON, compact, and SCIP snapshot export.

use super::{
    failure_percentage,
    profile::{
        Declaration, append_ndjson_line, apply_profile, count_relation, filter_snapshot_records,
        match_edge_record, profile_metadata, record_structure, snapshot_ndjson, structure,
        write_snapshot_record,
    },
    rate, source_warning,
};
use crate::{
    CodeIndex, RevRelation,
    git::GitRepo,
    identity::{self, STABLE_ID_VERSION},
    profile::IndexProfile,
    provenance::{self, Provenance},
    revision::{RevSymbol, RevisionDepth, RevisionGraph},
    revision_cache,
};
use anyhow::Result;
use rusqlite::params;
use std::io::{self, BufReader, BufWriter, Seek, Write};

impl CodeIndex<'_> {
    pub fn snapshot_ndjson(&self) -> Result<String> {
        self.snapshot_ndjson_profile(IndexProfile::Full)
    }

    pub fn snapshot_ndjson_profile(&self, profile: IndexProfile) -> Result<String> {
        Ok(snapshot_ndjson(self.worktree_snapshot_records(profile)?))
    }

    /// Write an Entire Graph compact v1 projection of the selected snapshot.
    pub fn write_compact_snapshot(
        &self,
        revision: Option<&str>,
        profile: IndexProfile,
        output: impl std::io::Write,
    ) -> Result<()> {
        crate::compact::write(&self.snapshot_records(revision, profile)?, output)
    }

    /// Write a SCIP index and return the machine-readable omission report.
    pub fn write_scip_snapshot(
        &self,
        revision: Option<&str>,
        profile: IndexProfile,
        output: impl std::io::Write,
    ) -> Result<serde_json::Value> {
        let records = self.snapshot_records(revision, profile)?;
        crate::scip::write(&records, output)
    }

    fn snapshot_records(
        &self,
        revision: Option<&str>,
        profile: IndexProfile,
    ) -> Result<Vec<serde_json::Value>> {
        match revision {
            Some(revision) => {
                let mut records = Vec::new();
                self.visit_revision_snapshot(revision, profile, |record| {
                    records.push(record);
                    Ok(())
                })?;
                Ok(records)
            }
            None => self.worktree_snapshot_records(profile),
        }
    }

    /// Write NDJSON in wire order while bounding the memory used by the body.
    pub fn write_ndjson_snapshot(
        &self,
        revision: Option<&str>,
        profile: IndexProfile,
        mut output: impl Write,
    ) -> Result<()> {
        if let Some(revision) = revision {
            return self.write_revision_ndjson(revision, profile, output);
        }
        if profile != IndexProfile::Full {
            for record in self.snapshot_records(revision, profile)? {
                write_snapshot_record(&mut output, &record)?;
            }
            return Ok(());
        }

        // The header reports counts from the end of the scan. Keep small
        // exports in memory, and spill larger bodies to a private temporary file.
        const BUFFER_BYTES: usize = 64 * 1024;
        let mut body =
            BufWriter::with_capacity(BUFFER_BYTES, tempfile::spooled_tempfile(4 * 1024 * 1024));
        let (header, summary) =
            self.full_worktree_snapshot(|record| write_snapshot_record(&mut body, &record))?;
        body.flush()?;
        let body = body.get_mut();
        body.rewind()?;
        write_snapshot_record(&mut output, &header)?;
        io::copy(
            &mut BufReader::with_capacity(BUFFER_BYTES, body),
            &mut output,
        )?;
        write_snapshot_record(&mut output, &summary)
    }

    fn worktree_snapshot_records(&self, profile: IndexProfile) -> Result<Vec<serde_json::Value>> {
        if profile == IndexProfile::Full {
            let mut records = vec![serde_json::Value::Null];
            let (header, summary) = self.full_worktree_snapshot(|record| {
                records.push(record);
                Ok(())
            })?;
            records[0] = header;
            records.push(summary);
            return Ok(records);
        }

        let tree = if self.revision_paths.has_explicit_rules() {
            crate::tree::TrackedTree::read_for_graph(self.project, &self.revision_paths)?
        } else {
            crate::tree::TrackedTree::read(self.project)?
        };
        Ok(apply_profile(
            self.working_light_records(&tree, profile)?,
            profile,
        ))
    }

    fn full_worktree_snapshot(
        &self,
        emit: impl FnMut(serde_json::Value) -> Result<()>,
    ) -> Result<(serde_json::Value, serde_json::Value)> {
        if self.revision_paths.has_explicit_rules() {
            let tree =
                crate::tree::TrackedTree::read_for_graph(self.project, &self.revision_paths)?;
            // A scoped export must keep the working index's visibility intact.
            let db = rusqlite::Connection::open_in_memory()?;
            CodeIndex::new(&db, self.project).emit_worktree_snapshot(&tree, emit)
        } else {
            let tree = crate::tree::TrackedTree::read(self.project)?;
            self.emit_worktree_snapshot(&tree, emit)
        }
    }

    fn working_light_records(
        &self,
        tree: &crate::tree::TrackedTree,
        profile: IndexProfile,
    ) -> Result<Vec<serde_json::Value>> {
        let depth = RevisionDepth::for_profile(profile);
        let graph = RevisionGraph::working_light(tree, depth.extract_mode())?;
        let warnings: Vec<_> = graph
            .unreadable_sources
            .iter()
            .map(|path| {
                source_warning(path, "W_SOURCE_UNREADABLE", "source file could not be read")
            })
            .collect();
        let indexed_files = graph.parsed.len();
        let source_files = indexed_files + warnings.len();
        let partial_failures = warnings.len();
        let flagged_percentage = failure_percentage(partial_failures, source_files);
        let mut records = vec![serde_json::json!({
            "record_type": "header",
            "schema_version": "1.2",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
            "view": "working_tree",
            "schema_features": ["partial_failures", "summary"],
            "warnings": warnings,
            "partial_failures": partial_failures,
        })];
        let summary = serde_json::json!({
            "record_type": "summary",
            "schema_version": "1.2",
            "files": graph.files.len(),
            "symbols": graph.symbols.len(),
            "warnings": warnings,
            "partial_failures": partial_failures,
            "completeness": {
                "status": if (source_files > 0 && graph.symbols.is_empty()) || flagged_percentage >= 5.0 {
                    "degraded"
                } else {
                    "ok"
                },
                "source_files": source_files,
                "indexed_files": indexed_files,
                "flagged_files": partial_failures,
                "flagged_percentage": flagged_percentage,
                "threshold_percentage": 5.0,
            }
        });
        records.extend(
            graph
                .files
                .iter()
                .map(|(path, digest)| snapshot_file(path, digest)),
        );
        visit_graph_records(
            &graph,
            false,
            |v| {
                records.push(v);
                Ok(())
            },
            |_| true,
            false,
        )?;
        records.push(summary);
        Ok(records)
    }

    fn emit_worktree_snapshot(
        &self,
        tree: &crate::tree::TrackedTree,
        mut output: impl FnMut(serde_json::Value) -> Result<()>,
    ) -> Result<(serde_json::Value, serde_json::Value)> {
        self.refresh_tree(tree, |_, _| Ok(()))?;
        let mut counts = serde_json::Map::new();
        let mut emit = |record: serde_json::Value| {
            if record["record_type"] == "relation" {
                count_relation(&mut counts, record["type"].as_str().expect("relation type"));
            }
            output(record)
        };
        let allowed = IndexProfile::Full.relation_set();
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
        let mut header = serde_json::json!({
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
            "relation_counts": null,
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
        });
        let mut files = self
            .db
            .prepare("SELECT path,digest FROM code_file WHERE project=? ORDER BY path")?;
        let mut rows = files.query([self.project])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            emit(snapshot_file(&path, row.get_ref(1)?.as_str()?))?;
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
                emit(serde_json::json!({
                    "record_type": "external",
                    "id": format!("external:import:{module}"),
                    "kind": "import",
                    "value": module,
                }))?;
            }
        }
        let mut structural_symbols = Vec::new();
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
            let symbol = serde_json::json!({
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
            });
            emit(symbol.clone())?;
            structural_symbols.push(symbol);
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
                emit(serde_json::json!({
                    "record_type": "unresolved_call",
                    "from_id": from_id,
                    "name": row.get::<_, String>(11)?,
                    "receiver": row.get::<_, String>(12)?,
                    "line": row.get::<_, i64>(8)?,
                }))?;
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
            emit(working_call_record(
                &from_id,
                &to_id,
                row.get(8)?,
                resolution.as_deref(),
                confidence,
            ))?;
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
            emit(serde_json::json!({
                "record_type": "relation",
                "from_id": format!("file:{from_path}"),
                "to_id": to_id,
                "type": "IMPORTS",
                "line": row.get::<_, i64>(3)?,
                "resolution": "import",
                "confidence": 1.0,
                "provenance": Provenance::Extracted,
            }))?;
        }
        let mut rels = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,tf.path,t.qualified,t.kind,c.line,c.kind,c.resolution,c.confidence,c.name,
                    s.stable_id,t.stable_id
             FROM code_rel c
             JOIN code_symbol s ON s.id=c.src
             JOIN code_file f ON f.id=s.file
             LEFT JOIN code_symbol t ON t.id=c.target
             LEFT JOIN code_file tf ON tf.id=t.file
             WHERE f.project=?1 AND (c.target IS NOT NULL OR c.inference IS NOT ?2)
             ORDER BY f.path,c.line,c.kind",
        )?;
        let mut seen_external = std::collections::BTreeSet::new();
        let mut rows = rels.query([self.project, crate::graph::CONSTRUCTOR_CANDIDATE])?;
        while let Some(row) = rows.next()? {
            let from_path: String = row.get(0)?;
            let from_id = match row
                .get::<_, Option<String>>(11)?
                .filter(|id| !id.is_empty())
            {
                Some(id) => id,
                None => identity::stable_id(
                    &from_path,
                    &row.get::<_, String>(2)?,
                    &row.get::<_, String>(1)?,
                ),
            };
            let kind = row.get_ref(7)?.as_str()?;
            if !allowed.contains(&kind) {
                continue;
            }
            let name: String = row.get(10)?;
            let to_path: Option<String> = row.get(3)?;
            let external = to_path
                .is_none()
                .then(|| crate::relations::external_descriptor(kind, &name))
                .flatten();
            let to_id = if let Some((id, _, _)) = &external {
                id.clone()
            } else {
                match to_path.as_deref() {
                    Some(path) => match row
                        .get::<_, Option<String>>(12)?
                        .filter(|id| !id.is_empty())
                    {
                        Some(id) => id,
                        None => identity::stable_id(
                            path,
                            &row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                            &row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                        ),
                    },
                    None => format!("unresolved:{name}"),
                }
            };
            if let Some((id, external_kind, value)) = external
                && seen_external.insert(id.clone())
            {
                emit(serde_json::json!({
                    "record_type": "external",
                    "id": id,
                    "kind": external_kind,
                    "value": value,
                }))?;
            }
            let resolution: Option<String> = row.get(8)?;
            let confidence: Option<f64> = row.get(9)?;
            let mut record = serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": kind,
                "line": row.get::<_, i64>(6)?,
                "resolution": resolution,
                "confidence": confidence,
                "provenance": provenance::from_resolution(resolution.as_deref(), confidence),
            });
            attach_flow_evidence(&mut record, Some(&from_path), to_path.as_deref());
            emit(record)?;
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
            emit(serde_json::json!({
                "record_type": "relation",
                "from_id": from_id,
                "to_id": to_id,
                "type": "HANDLES_ROUTE",
                "line": row.get::<_, i64>(3)?,
                "resolution": "pattern",
                "confidence": 0.7,
                "provenance": provenance::http_route(),
            }))?;
            emit(serde_json::json!({
                "record_type": "external",
                "id": to_id,
                "kind": "route",
                "value": route,
            }))?;
        }
        self.append_cochange_edges(&mut emit, "HEAD")?;
        for edge in record_structure(&structural_symbols) {
            emit(edge.record(false))?;
        }
        drop(structural_symbols);
        let health = self.health_for_tree(tree)?;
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
        header["warnings"] = serde_json::Value::Array(warning_values.clone());
        header["partial_failures"] = serde_json::json!(health.parse_failed_files);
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
        let mut summary = serde_json::json!({
            "record_type": "summary",
            "schema_version": "1.2",
            "files": files,
            "symbols": symbols,
            "relations": null,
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
        });
        profile_metadata(&mut header, IndexProfile::Full, &counts);
        profile_metadata(&mut summary, IndexProfile::Full, &counts);
        Ok((header, summary))
    }

    pub fn snapshot_revision_ndjson(&self, revision: &str) -> Result<String> {
        self.snapshot_revision_ndjson_profile(revision, IndexProfile::Full)
    }

    pub fn snapshot_revision_ndjson_profile(
        &self,
        revision: &str,
        profile: IndexProfile,
    ) -> Result<String> {
        let mut bytes = Vec::new();
        self.write_revision_ndjson(revision, profile, &mut bytes)?;
        Ok(String::from_utf8(bytes)?)
    }

    /// Stream a committed snapshot without retaining the serialized graph.
    pub fn write_revision_ndjson(
        &self,
        revision: &str,
        profile: IndexProfile,
        mut writer: impl std::io::Write,
    ) -> Result<()> {
        self.visit_revision_snapshot(revision, profile, |record| {
            serde_json::to_writer(&mut writer, &record)?;
            writer.write_all(b"\n")?;
            Ok(())
        })
    }

    fn visit_revision_snapshot(
        &self,
        revision: &str,
        profile: IndexProfile,
        mut emit: impl FnMut(serde_json::Value) -> Result<()>,
    ) -> Result<()> {
        let depth = RevisionDepth::for_profile(profile);
        let graph = self.load_revision_at_depth(revision, depth)?;
        let warnings = graph
            .unreadable_sources
            .iter()
            .map(|path| {
                source_warning(
                    path,
                    "W_SOURCE_UNREADABLE",
                    "committed source blob was skipped",
                )
            })
            .collect::<Vec<_>>();
        let partial_failures = warnings.len();
        let source_files = graph.files.len() + partial_failures;
        let flagged_percentage = failure_percentage(partial_failures, source_files);
        // The header precedes all edges. Count in emission order and retain
        // borrowed target ids so we can filter externals before writing them.
        let allowed = profile.relation_set();
        let mut counts = serde_json::Map::new();
        let mut history = Vec::new();
        if profile == IndexProfile::Full {
            let paths = graph.files.keys().cloned().collect();
            self.append_cochange_edges_with_paths(
                &mut |record| {
                    count_relation(&mut counts, "FILE_CHANGES_WITH");
                    history.push(record);
                    Ok(())
                },
                &graph.rev,
                &paths,
            )?;
        }
        let mut referenced = std::collections::HashSet::new();
        for relation in &graph.relations {
            if allowed.contains(&relation.kind.as_str()) {
                count_relation(&mut counts, &relation.kind);
                if relation.to_id.starts_with("external:") {
                    referenced.insert(relation.to_id.as_str());
                }
            }
        }
        let structural = structure(graph.symbols.iter().map(|s| Declaration {
            path: &s.path,
            qualified: &s.qualified,
            name: &s.name,
            id: &s.id,
            start: s.start as u64,
            end: s.end as u64,
        }));
        for edge in &structural {
            if allowed.contains(&edge.kind) {
                count_relation(&mut counts, edge.kind);
            }
        }
        let mut header = serde_json::json!({
            "record_type": "header",
            "schema_version": "1.2",
            "stable_id_version": STABLE_ID_VERSION,
            "project": self.project,
            "view": "committed_tree",
            "revision": graph.rev,
            "tree": graph.tree,
            "path_selection": graph.path_selection,
            "schema_features": [
                "relation_provenance",
                "relation_resolution",
                "committed_path_selection",
                "summary"
            ],
            "relation_counts": null,
            "warnings": warnings,
            "partial_failures": partial_failures,
        });
        profile_metadata(&mut header, profile, &counts);
        emit(header)?;
        for (path, digest) in &graph.files {
            emit(snapshot_file(path, digest))?;
        }
        for edge in history {
            emit(edge)?;
        }
        visit_graph_records(
            &graph,
            true,
            |record| {
                if record["record_type"] == "external"
                    && !referenced.contains(record["id"].as_str().unwrap_or_default())
                {
                    return Ok(());
                }
                emit(record)
            },
            |kind| allowed.contains(&kind),
            profile == IndexProfile::Fast,
        )?;
        for edge in structural {
            if allowed.contains(&edge.kind) {
                emit(edge.record(profile == IndexProfile::Fast))?;
            }
        }
        let mut summary = serde_json::json!({
            "record_type": "summary",
            "schema_version": "1.2",
            "files": graph.files.len(),
            "symbols": graph.symbols.len(),
            "relations": null,
            "warnings": warnings,
            "partial_failures": partial_failures,
            "completeness": {
                "status": if flagged_percentage >= 5.0 { "degraded" } else { "ok" },
                "source_files": source_files,
                "indexed_files": graph.files.len(),
                "flagged_files": partial_failures,
                "flagged_percentage": flagged_percentage,
                "threshold_percentage": 5.0,
            },
        });
        profile_metadata(&mut summary, profile, &counts);
        emit(summary)
    }

    pub fn symbols_ndjson(&self, file: Option<&str>) -> Result<String> {
        self.symbols_ndjson_profile(file, IndexProfile::Full)
    }

    pub fn symbols_ndjson_profile(
        &self,
        file: Option<&str>,
        profile: IndexProfile,
    ) -> Result<String> {
        if profile != IndexProfile::Full || self.revision_paths.has_explicit_rules() {
            return Ok(filter_snapshot_records(
                self.worktree_snapshot_records(profile)?,
                |record| {
                    record.get("record_type").and_then(|value| value.as_str()) == Some("symbol")
                        && file.is_none_or(|path| {
                            record.get("path").and_then(|value| value.as_str()) == Some(path)
                        })
                },
            ));
        }
        self.symbols_ndjson_full(file)
    }

    fn symbols_ndjson_full(&self, file: Option<&str>) -> Result<String> {
        self.refresh()?;
        let mut lines = Vec::new();
        let mut sql = String::from(
            "SELECT f.path,s.name,s.qualified,s.kind,s.first_line,s.last_line,s.is_test,
                    COALESCE(s.signature,''), COALESCE(s.stable_id,'')
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=?1",
        );
        let mut values = vec![self.project];
        if let Some(file) = file {
            sql.push_str(" AND f.path=?2");
            values.push(file);
        }
        sql.push_str(" ORDER BY f.path,s.first_line,s.qualified");
        let mut symbols = self.db.prepare(&sql)?;
        let mut rows = symbols.query(rusqlite::params_from_iter(values))?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            let kind: String = row.get(3)?;
            let qualified: String = row.get(2)?;
            let stored: String = row.get(8)?;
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
                    "signature": row.get::<_, String>(7)?,
                    "is_test": row.get::<_, i64>(6)? != 0,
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
        let depth = RevisionDepth::for_profile(profile);
        let symbols = if let Some(file) = file {
            let repo = GitRepo::open(self.project)?;
            let commit = repo.resolve(revision)?;
            let mut paths = self.revision_paths.select(&repo, &commit)?.source;
            paths.retain(|path| path == file);
            RevisionGraph::symbols_selected(&repo, &commit, self.db, &paths, depth)?
        } else {
            self.load_revision_at_depth(revision, depth)?.symbols
        };
        Ok(snapshot_ndjson(
            symbols
                .iter()
                .map(|symbol| revision_symbol_record(symbol, true)),
        ))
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
        if profile == IndexProfile::Full
            && !self.revision_paths.has_explicit_rules()
            && relation == Some("CALLS")
            && (from.is_some() || to.is_some())
        {
            return self.working_call_edges(from, to);
        }
        Ok(filter_snapshot_records(
            self.worktree_snapshot_records(profile)?,
            |record| match_edge_record(record, from, to, relation),
        ))
    }

    fn working_call_edges(&self, from: Option<&str>, to: Option<&str>) -> Result<String> {
        self.refresh()?;
        let (endpoint, column) = match (from, to) {
            (Some(id), _) => (id, "caller"),
            (None, Some(id)) => (id, "target"),
            (None, None) => unreachable!("filtered call export requires an endpoint"),
        };
        // The stable ID index also finds empty IDs in migrated indexes. Rebuild
        // those IDs with the same formula as the snapshot.
        let sql = format!(
            "WITH focus(id) AS (
                SELECT s.id FROM code_symbol s INDEXED BY code_by_stable_id
                JOIN code_file f ON f.id=s.file
                WHERE s.stable_id=?2 AND f.project=?1
                UNION
                SELECT s.id FROM code_symbol s INDEXED BY code_by_stable_id
                JOIN code_file f ON f.id=s.file
                WHERE s.stable_id='' AND f.project=?1
                  AND ?3 || ':' || f.path || ':' || s.kind || ':' || s.qualified = ?2
             )
             SELECT COALESCE(NULLIF(s.stable_id,''),?3 || ':' || f.path || ':' || s.kind || ':' || s.qualified),
                    COALESCE(NULLIF(t.stable_id,''),?3 || ':' || tf.path || ':' || t.kind || ':' || t.qualified),
                    c.line,c.resolution,c.confidence
             FROM focus CROSS JOIN code_call c ON c.{column}=focus.id
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file AND f.project=?1
             JOIN code_symbol t ON t.id=c.target
             JOIN code_file tf ON tf.id=t.file
             ORDER BY f.path,c.line,s.id,c.name,c.receiver,c.col",
        );
        let mut statement = self.db.prepare(&sql)?;
        let mut rows = statement.query(params![self.project, endpoint, STABLE_ID_VERSION])?;
        let mut output = String::new();
        while let Some(row) = rows.next()? {
            let source = row.get_ref(0)?.as_str()?;
            let target = row.get_ref(1)?.as_str()?;
            if from.is_some_and(|id| id != source) || to.is_some_and(|id| id != target) {
                continue;
            }
            let record = working_call_record(
                source,
                target,
                row.get(2)?,
                row.get_ref(3)?.as_str_or_null()?,
                row.get(4)?,
            );
            append_ndjson_line(&mut output, &record);
        }
        Ok(output)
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
        if profile == IndexProfile::Full
            && let Some(kind) = relation
            && kind != "FILE_CHANGES_WITH"
            && crate::relations::RELATION_TYPES.contains(&kind)
            && let Some(endpoint) = from.or(to)
        {
            let repo = GitRepo::open(self.project)?;
            return revision_cache::navigate(
                self.db,
                &repo,
                revision,
                &self.revision_paths,
                |_, index| {
                    let mut result = String::new();
                    for edge in index.edges(endpoint, from.is_some(), kind)? {
                        if from.is_some_and(|want| want != edge.from_id)
                            || to.is_some_and(|want| want != edge.to_id)
                        {
                            continue;
                        }
                        let (source, target) = match (kind, edge.resolution.as_str()) {
                            ("DATA_FLOWS", "argument_flow") => (index.symbol(&edge.from_id)?, None),
                            ("DATA_FLOWS", "return_flow") => (None, index.symbol(&edge.to_id)?),
                            _ => (None, None),
                        };
                        let record = revision_relation_record(
                            &edge,
                            source.as_ref().map(|symbol| symbol.path.as_str()),
                            target.as_ref().map(|symbol| symbol.path.as_str()),
                        );
                        append_ndjson_line(&mut result, &record);
                    }
                    Ok(result)
                },
            );
        }
        Ok(filter_snapshot_records(
            self.snapshot_records(Some(revision), profile)?,
            |record| match_edge_record(record, from, to, relation),
        ))
    }


    fn append_cochange_edges(
        &self,
        emit: &mut impl FnMut(serde_json::Value) -> Result<()>,
        revision: &str,
    ) -> Result<()> {
        let mut stmt = self
            .db
            .prepare("SELECT path FROM code_file WHERE project=? ORDER BY path")?;
        let paths = stmt
            .query_map([self.project], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()?;
        self.append_cochange_edges_with_paths(emit, revision, &paths)
    }

    fn append_cochange_edges_with_paths(
        &self,
        emit: &mut impl FnMut(serde_json::Value) -> Result<()>,
        revision: &str,
        paths: &std::collections::BTreeSet<String>,
    ) -> Result<()> {
        let repo = GitRepo::open(self.project)?;
        if repo.resolve(revision).is_err() {
            return Ok(());
        }
        for (left, right, count) in repo.cochange_pairs(revision, paths, 128)? {
            emit(serde_json::json!({
                "record_type": "relation",
                "from_id": format!("file:{left}"),
                "to_id": format!("file:{right}"),
                "type": "FILE_CHANGES_WITH",
                "line": 0,
                "resolution": "history",
                "confidence": (count as f64 / 4.0).min(1.0),
                "count": count,
                "provenance": provenance::cochange(),
            }))?;
        }
        Ok(())
    }

}

fn visit_graph_records(
    graph: &RevisionGraph,
    body_hash: bool,
    mut emit: impl FnMut(serde_json::Value) -> Result<()>,
    include: impl Fn(&str) -> bool,
    fast: bool,
) -> Result<()> {
    for external in &graph.externals {
        let (kind, value) = if let Some(value) = external.strip_prefix("route:") {
            ("route", value)
        } else if let Some((kind, value)) = external.split_once(':')
            && matches!(
                kind,
                "http" | "channel" | "tool" | "grpc" | "graphql" | "trpc" | "config" | "resource"
            )
        {
            (kind, value)
        } else {
            ("import", external.as_str())
        };
        emit(serde_json::json!({
            "record_type": "external",
            "id": format!("external:{kind}:{value}"),
            "kind": kind,
            "value": value,
        }))?;
    }
    for symbol in &graph.symbols {
        emit(revision_symbol_record(symbol, body_hash))?;
    }
    let symbol_paths: std::collections::HashMap<_, _> = graph
        .symbols
        .iter()
        .map(|symbol| (symbol.id.as_str(), symbol.path.as_str()))
        .collect();
    for relation in &graph.relations {
        if !include(&relation.kind) {
            continue;
        }
        let mut record = revision_relation_record(
            relation,
            symbol_paths.get(relation.from_id.as_str()).copied(),
            symbol_paths.get(relation.to_id.as_str()).copied(),
        );
        if fast {
            record.as_object_mut().unwrap().remove("provenance");
        }
        emit(record)?;
    }
    Ok(())
}

fn revision_symbol_record(symbol: &RevSymbol, body_hash: bool) -> serde_json::Value {
    let mut record = serde_json::json!({
        "record_type": "symbol",
        "id": symbol.id,
        "kind": symbol.kind,
        "name": symbol.name,
        "qualified": symbol.qualified,
        "path": symbol.path,
        "start": symbol.start,
        "end": symbol.end,
        "signature": symbol.signature,
        "is_test": symbol.is_test,
        "language": symbol.language,
    });
    if body_hash {
        record["body_hash"] = serde_json::json!(symbol.body_hash);
    }
    record
}

fn revision_relation_record(
    relation: &RevRelation,
    from: Option<&str>,
    to: Option<&str>,
) -> serde_json::Value {
    let mut record = serde_json::json!({
        "record_type": "relation",
        "from_id": relation.from_id,
        "to_id": relation.to_id,
        "type": relation.kind,
        "line": relation.line,
        "resolution": relation.resolution,
        "confidence": relation.confidence,
        "provenance": relation.provenance,
    });
    attach_flow_evidence(&mut record, from, to);
    record
}

fn working_call_record(
    from: &str,
    to: &str,
    line: i64,
    resolution: Option<&str>,
    confidence: Option<f64>,
) -> serde_json::Value {
    serde_json::json!({
        "record_type": "relation",
        "from_id": from,
        "to_id": to,
        "type": "CALLS",
        "line": line,
        "resolution": resolution,
        "confidence": confidence,
        "provenance": provenance::from_resolution(resolution, confidence),
    })
}

fn attach_flow_evidence(record: &mut serde_json::Value, from: Option<&str>, to: Option<&str>) {
    if record["type"] != "DATA_FLOWS" {
        return;
    }
    let (kind, path) = match record["resolution"].as_str() {
        Some("return_flow") => ("return_flow", to),
        Some("argument_flow") => ("argument_flow", from),
        _ => return,
    };
    if let Some(path) = path {
        let line = record["line"].as_u64();
        record["evidence"] = serde_json::json!([{
            "kind": kind,
            "file_path": path,
            "start_line": line,
            "end_line": line,
        }]);
    }
}

fn snapshot_file(path: &str, digest: &str) -> serde_json::Value {
    serde_json::json!({
        "record_type": "file",
        "id": format!("file:{path}"),
        "path": path,
        "digest": digest,
        "language": identity::language(path),
    })
}

