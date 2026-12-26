//! Graph projection from code, memory loci, checkpoints, knowledge, and co-change sources.

use super::{MAX_COCHANGE_FILES, json_text, memory_active, table_exists};
use anyhow::Result;
use memora_memory::store::SCOPED;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet};

#[allow(clippy::too_many_arguments)]
fn upsert_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
    label: &str,
    path: &str,
    name: &str,
    now: i64,
) -> Result<()> {
    if key.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT INTO graph_node(project,kind,key,label,path,name,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(project,kind,key) DO UPDATE SET
           label=CASE WHEN excluded.label='' THEN graph_node.label ELSE excluded.label END,
           path=CASE WHEN excluded.path='' THEN graph_node.path ELSE excluded.path END,
           name=CASE WHEN excluded.name='' THEN graph_node.name ELSE excluded.name END,
           updated_at=excluded.updated_at",
        params![project, kind, key, label, path, name, now],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn ensure_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
    label: &str,
    path: &str,
    name: &str,
    now: i64,
) -> Result<()> {
    if key.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT OR IGNORE INTO graph_node(project,kind,key,label,path,name,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![project, kind, key, label, path, name, now],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn upsert_edge(
    db: &Connection,
    project: &str,
    src_kind: &str,
    src_key: &str,
    dst_kind: &str,
    dst_key: &str,
    kind: &str,
    provenance: &str,
    now: i64,
) -> Result<()> {
    if src_key.is_empty() || dst_key.is_empty() {
        return Ok(());
    }
    db.execute(
        "INSERT INTO graph_edge(
           project,src_kind,src_key,dst_kind,dst_key,kind,provenance,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8)
         ON CONFLICT(project,src_kind,src_key,dst_kind,dst_key,kind) DO UPDATE SET
           provenance=excluded.provenance, updated_at=excluded.updated_at",
        params![
            project, src_kind, src_key, dst_kind, dst_key, kind, provenance, now
        ],
    )?;
    Ok(())
}

fn symbol_key(stable_id: &str, path: &str, name: &str) -> String {
    if !stable_id.is_empty() {
        stable_id.to_string()
    } else {
        format!("{path}#{name}")
    }
}

pub(super) fn project_code(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "code_file")? || !table_exists(db, "code_symbol")? {
        return Ok(());
    }
    // Backfill starts from an empty project. Materialize each file once,
    // including both projections of documentation files, then bulk-project
    // symbols in the same order as the row-wise upserts (colliding stable IDs).
    db.execute(
        "INSERT INTO graph_node(project,kind,key,label,path,name,updated_at)
         SELECT project,'file',path,path,path,'',?2 FROM code_file
         WHERE project=?1 AND path!=''
         UNION ALL
         SELECT project,'doc',path,path,path,'',?2 FROM code_file
         WHERE project=?1 AND (
           lower(path) LIKE '%.md' OR lower(path) LIKE '%.txt' OR lower(path) LIKE '%.rst'
           OR lower(path) LIKE '%.adoc' OR lower(path) LIKE '%.json' OR lower(path) LIKE '%.yaml'
           OR lower(path) LIKE '%.yml' OR lower(path) LIKE '%.docx' OR lower(path) LIKE '%.pdf'
           OR lower(path) LIKE '%.xlsx' OR lower(path) LIKE '%.pptx'
         )",
        params![project, now],
    )?;
    db.execute(
        "INSERT INTO graph_node(project,kind,key,label,path,name,updated_at)
         SELECT f.project,'code_symbol',coalesce(nullif(s.stable_id,''),f.path||'#'||s.qualified),
                s.qualified,f.path,s.name,?2
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 ORDER BY f.path,s.qualified,s.stable_id,s.rowid
         ON CONFLICT(project,kind,key) DO UPDATE SET
           label=CASE WHEN excluded.label='' THEN graph_node.label ELSE excluded.label END,
           path=CASE WHEN excluded.path='' THEN graph_node.path ELSE excluded.path END,
           name=CASE WHEN excluded.name='' THEN graph_node.name ELSE excluded.name END,
           updated_at=excluded.updated_at",
        params![project, now],
    )?;
    // Distinct files can share a symbol key. Project every edge from the
    // original rows, including those hidden by the node-key conflict above.
    db.execute(
        "INSERT INTO graph_edge(project,src_kind,src_key,dst_kind,dst_key,kind,provenance,created_at,updated_at)
         SELECT f.project,'code_symbol',coalesce(nullif(s.stable_id,''),f.path||'#'||s.qualified),
                'file',f.path,'DEFINED_IN','exact',?2,?2
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND f.path!=''
         ON CONFLICT(project,src_kind,src_key,dst_kind,dst_key,kind) DO NOTHING",
        params![project, now],
    )?;
    Ok(())
}

pub(super) fn project_loci(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "memory_locus")? {
        return Ok(());
    }
    let mut stmt = db.prepare(&format!(
        "{SCOPED}
         SELECT m.id, m.kind, m.content, l.path, l.stable_id, l.symbol_name
         FROM memory_locus l JOIN scoped m ON m.id=l.memory_id
         WHERE m.status='active'
         ORDER BY m.id, l.path, l.stable_id, l.symbol_name"
    ))?;
    let rows = stmt.query_map(params![project, now], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            json_text(row.get::<_, String>(1)?),
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, String>(5)?,
        ))
    })?;
    for row in rows {
        let (id, kind, content, path, stable_id, symbol_name) = row?;
        let node_kind = if kind == "decision" {
            "decision"
        } else {
            "memory"
        };
        let key = id.to_string();
        let label = content.chars().take(80).collect::<String>();
        upsert_node(
            db,
            project,
            node_kind,
            &key,
            &label,
            &path,
            &symbol_name,
            now,
        )?;
        upsert_node(
            db,
            project,
            "memory",
            &key,
            &label,
            &path,
            &symbol_name,
            now,
        )?;
        if !path.is_empty() {
            let file_kind = if memora_knowledge::docs_path(&path) {
                "doc"
            } else {
                "file"
            };
            upsert_node(db, project, file_kind, &path, &path, &path, "", now)?;
            upsert_edge(
                db,
                project,
                node_kind,
                &key,
                file_kind,
                &path,
                "ANCHORED_TO",
                "exact",
                now,
            )?;
        }
        if !stable_id.is_empty() || !symbol_name.is_empty() {
            let symbol = resolve_symbol_key(db, project, &path, &stable_id, &symbol_name)?;
            ensure_node(
                db,
                project,
                "code_symbol",
                &symbol,
                &symbol_name,
                &path,
                &symbol_name,
                now,
            )?;
            upsert_edge(
                db,
                project,
                node_kind,
                &key,
                "code_symbol",
                &symbol,
                "ANCHORED_TO",
                "exact",
                now,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn resolve_projected_symbol(
    db: &Connection,
    project: &str,
    path: &str,
    stable_id: &str,
    name: &str,
) -> Result<String> {
    resolve_symbol_key(db, project, path, stable_id, name)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert_projected_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
    label: &str,
    path: &str,
    name: &str,
    now: i64,
) -> Result<()> {
    upsert_node(db, project, kind, key, label, path, name, now)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_projected_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
    label: &str,
    path: &str,
    name: &str,
    now: i64,
) -> Result<()> {
    ensure_node(db, project, kind, key, label, path, name, now)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn upsert_projected_edge(
    db: &Connection,
    project: &str,
    src_kind: &str,
    src_key: &str,
    dst_kind: &str,
    dst_key: &str,
    kind: &str,
    provenance: &str,
    now: i64,
) -> Result<()> {
    upsert_edge(
        db, project, src_kind, src_key, dst_kind, dst_key, kind, provenance, now,
    )
}

fn resolve_symbol_key(
    db: &Connection,
    project: &str,
    path: &str,
    stable_id: &str,
    name: &str,
) -> Result<String> {
    if !stable_id.is_empty() {
        return Ok(stable_id.to_string());
    }
    if table_exists(db, "code_symbol")? && table_exists(db, "code_file")? {
        let found: Option<String> = db
            .query_row(
                "SELECT s.stable_id FROM code_symbol s JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND (?2='' OR f.path=?2) AND (s.name=?3 OR s.qualified=?3)
                 ORDER BY s.stable_id LIMIT 1",
                params![project, path, name],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(stable_id) = found.filter(|value| !value.is_empty()) {
            return Ok(stable_id);
        }
    }
    Ok(symbol_key("", path, name))
}

pub(super) fn project_checkpoints(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "work_checkpoint")? {
        return Ok(());
    }
    let mut checkpoints =
        db.prepare("SELECT id, intent FROM work_checkpoint WHERE project=? ORDER BY id")?;
    for row in checkpoints.query_map([project], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (id, intent) = row?;
        upsert_node(db, project, "checkpoint", &id, &intent, "", "", now)?;
    }
    if table_exists(db, "work_checkpoint_slice")? {
        let mut slices = db.prepare(
            "SELECT checkpoint_id, session_id FROM work_checkpoint_slice
             WHERE project=? ORDER BY checkpoint_id, session_id",
        )?;
        for row in slices.query_map([project], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })? {
            let (checkpoint, session) = row?;
            upsert_node(db, project, "session", &session, &session, "", "", now)?;
            upsert_edge(
                db,
                project,
                "checkpoint",
                &checkpoint,
                "session",
                &session,
                "PRODUCED_BY_SESSION",
                "exact",
                now,
            )?;
        }
    }
    if table_exists(db, "work_checkpoint_change")? {
        let mut changes = db.prepare(
            "SELECT checkpoint_id, path, ifnull(stable_id,''), ifnull(symbol_name,'')
             FROM work_checkpoint_change WHERE project=?
             ORDER BY checkpoint_id, path, stable_id, symbol_name",
        )?;
        for row in changes.query_map([project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })? {
            let (checkpoint, path, stable_id, symbol_name) = row?;
            if !path.is_empty() {
                upsert_node(db, project, "file", &path, &path, &path, "", now)?;
                upsert_edge(
                    db,
                    project,
                    "file",
                    &path,
                    "checkpoint",
                    &checkpoint,
                    "MODIFIED_BY_CHECKPOINT",
                    "exact",
                    now,
                )?;
            }
            if !stable_id.is_empty() || !symbol_name.is_empty() {
                let symbol = resolve_symbol_key(db, project, &path, &stable_id, &symbol_name)?;
                ensure_node(
                    db,
                    project,
                    "code_symbol",
                    &symbol,
                    &symbol_name,
                    &path,
                    &symbol_name,
                    now,
                )?;
                upsert_edge(
                    db,
                    project,
                    "code_symbol",
                    &symbol,
                    "checkpoint",
                    &checkpoint,
                    "MODIFIED_BY_CHECKPOINT",
                    "exact",
                    now,
                )?;
            }
        }
    }
    if table_exists(db, "work_checkpoint_commit")? {
        let mut commits = db.prepare(
            "SELECT checkpoint_id, commit_sha, confidence FROM work_checkpoint_commit
             WHERE project=? ORDER BY checkpoint_id, commit_sha",
        )?;
        for row in commits.query_map([project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })? {
            let (checkpoint, sha, confidence) = row?;
            upsert_node(db, project, "commit", &sha, &sha, "", "", now)?;
            let provenance = if confidence == "explicit" {
                "exact"
            } else {
                "inferred"
            };
            upsert_edge(
                db,
                project,
                "checkpoint",
                &checkpoint,
                "commit",
                &sha,
                "COMMITTED_IN",
                provenance,
                now,
            )?;
        }
    }
    if table_exists(db, "work_checkpoint_pr")? {
        let mut prs = db.prepare(
            "SELECT checkpoint_id, provider, pr_number, confidence FROM work_checkpoint_pr
             WHERE project=? ORDER BY checkpoint_id, provider, pr_number",
        )?;
        for row in prs.query_map([project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        })? {
            let (checkpoint, provider, number, confidence) = row?;
            let key = format!("{provider}:{number}");
            upsert_node(db, project, "pr", &key, &key, "", "", now)?;
            let provenance = if confidence == "explicit" {
                "exact"
            } else {
                "inferred"
            };
            upsert_edge(
                db,
                project,
                "checkpoint",
                &checkpoint,
                "pr",
                &key,
                "LINKED_TO_PR",
                provenance,
                now,
            )?;
        }
    }
    Ok(())
}

pub(super) fn project_knowledge(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "knowledge_node")? {
        return Ok(());
    }
    let mut nodes = db.prepare(
        "SELECT id, kind, name, ifnull(path,''), ifnull(symbol_id,''), memory_id, source
         FROM knowledge_node WHERE project=? AND present=1
         ORDER BY id",
    )?;
    for row in nodes.query_map([project], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<i64>>(5)?,
            row.get::<_, String>(6)?,
        ))
    })? {
        let (id, kind, name, path, symbol_id, memory_id, source) = row?;
        upsert_node(db, project, "knowledge_node", &id, &name, &path, &name, now)?;
        if !symbol_id.is_empty() {
            ensure_node(
                db,
                project,
                "code_symbol",
                &symbol_id,
                &name,
                &path,
                &name,
                now,
            )?;
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &id,
                "code_symbol",
                &symbol_id,
                "REALIZES_KNOWLEDGE",
                "extracted",
                now,
            )?;
        }
        if let Some(memory_id) = memory_id
            && memory_active(db, project, memory_id, now)?
        {
            let memory_kind = memory_node_kind(db, memory_id)?;
            let key = memory_id.to_string();
            upsert_node(db, project, memory_kind, &key, &name, &path, "", now)?;
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &id,
                memory_kind,
                &key,
                "EXPLAINS_DECISION",
                "extracted",
                now,
            )?;
        }
        if let Some(doc) = doc_path(&path, &source) {
            upsert_node(db, project, "doc", &doc, &doc, &doc, "", now)?;
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &id,
                "doc",
                &doc,
                "REFERENCES_DOC",
                "extracted",
                now,
            )?;
        }
        if kind == "code_symbol" && !symbol_id.is_empty() {
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &id,
                "code_symbol",
                &symbol_id,
                "REALIZES_KNOWLEDGE",
                "extracted",
                now,
            )?;
        }
    }
    if table_exists(db, "knowledge_relation")? {
        let mut rels = db.prepare(
            "SELECT kind, from_id, to_id FROM knowledge_relation
             WHERE project=? AND present=1 ORDER BY kind, from_id, to_id",
        )?;
        for row in rels.query_map([project], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })? {
            let (kind, from_id, to_id) = row?;
            upsert_edge(
                db,
                project,
                "knowledge_node",
                &from_id,
                "knowledge_node",
                &to_id,
                &kind.to_ascii_uppercase(),
                "extracted",
                now,
            )?;
        }
    }
    Ok(())
}

fn memory_node_kind(db: &Connection, memory_id: i64) -> Result<&'static str> {
    let kind: Option<String> = db
        .query_row("SELECT kind FROM memory WHERE id=?", [memory_id], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(if kind.as_deref().map(json_text_ref) == Some("decision") {
        "decision"
    } else {
        "memory"
    })
}

fn json_text_ref(value: &str) -> &str {
    value.trim_matches('"')
}

fn doc_path(path: &str, source: &str) -> Option<String> {
    if memora_knowledge::docs_path(path) {
        return Some(path.to_string());
    }
    source.strip_prefix("doc:").and_then(|rest| {
        let path = rest
            .split_once(':')
            .map(|(path, _)| path.to_string())
            .unwrap_or_else(|| rest.to_string());
        memora_knowledge::docs_path(&path).then_some(path)
    })
}

pub(super) fn project_cochange(
    db: &Connection,
    project: &str,
    pairs: &[(String, String)],
    now: i64,
) -> Result<()> {
    for (left, right) in pairs {
        upsert_node(db, project, "file", left, left, left, "", now)?;
        upsert_node(db, project, "file", right, right, right, "", now)?;
        upsert_edge(
            db,
            project,
            "file",
            left,
            "file",
            right,
            "CO_CHANGES_WITH",
            "inferred",
            now,
        )?;
    }
    project_checkpoint_cochange(db, project, now)?;
    Ok(())
}

pub(super) fn project_checkpoint_cochange(db: &Connection, project: &str, now: i64) -> Result<()> {
    if !table_exists(db, "work_checkpoint_change")? {
        return Ok(());
    }
    let mut stmt = db.prepare(
        "SELECT checkpoint_id, path FROM work_checkpoint_change
         WHERE project=? ORDER BY checkpoint_id, path",
    )?;
    let mut grouped: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in stmt.query_map([project], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })? {
        let (checkpoint, path) = row?;
        grouped.entry(checkpoint).or_default().insert(path);
    }
    for files in grouped.into_values() {
        if files.len() < 2 || files.len() > MAX_COCHANGE_FILES {
            continue;
        }
        let files: Vec<_> = files.into_iter().collect();
        for i in 0..files.len() {
            for j in i + 1..files.len() {
                upsert_edge(
                    db,
                    project,
                    "file",
                    &files[i],
                    "file",
                    &files[j],
                    "CO_CHANGES_WITH",
                    "inferred",
                    now,
                )?;
            }
        }
    }
    Ok(())
}
