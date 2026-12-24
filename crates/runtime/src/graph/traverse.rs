//! Cross-domain graph traversal and anchored memory queries.

use super::{
    AnchoredMemory, DEFAULT_DEPTH, DEFAULT_LIMIT, GraphEdge, GraphNode, GraphPath, MAX_DEPTH,
    MAX_LIMIT, MAX_VISIT, TraverseReport, TraverseRequest, ensure_synced, json_text, memory_active,
    table_exists,
};
use anyhow::{Result, ensure};
use memora_memory::store::SCOPED;
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

pub fn traverse(
    db: &Connection,
    project: &str,
    root: &Path,
    request: &TraverseRequest,
    now: i64,
) -> Result<TraverseReport> {
    ensure_synced(db, project, root, now)?;
    if request.cross_repo {
        prepare_cross_repo(db, project, now)?;
    }
    let start = resolve_start(db, project, request)?;
    ensure!(
        node_visible(db, project, project, &start, now)?,
        "unknown {} {}",
        start.kind,
        start.key
    );
    let depth = request.depth.unwrap_or(DEFAULT_DEPTH).clamp(1, MAX_DEPTH);
    let limit = request.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let node_filter: BTreeSet<_> = request.node_kinds.iter().cloned().collect();
    let edge_filter: BTreeSet<_> = request.edge_kinds.iter().cloned().collect();

    let mut walked = BTreeMap::<NodeId, GraphNode>::new();
    let mut matched = BTreeMap::<NodeId, GraphNode>::new();
    let mut edges = BTreeMap::<EdgeId, GraphEdge>::new();
    let mut parent: Parents = BTreeMap::new();
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    let start_id = node_id(&start);
    walked.insert(start_id.clone(), start.clone());
    matched.insert(start_id.clone(), start.clone());
    visited.insert(start_id.clone());
    queue.push_back((start_id, 0usize));

    while let Some((current, dist)) = queue.pop_front() {
        if dist >= depth || visited.len() >= MAX_VISIT {
            continue;
        }
        let mut neighbors = neighbors(
            db,
            project,
            &current.0,
            &current.1,
            &current.2,
            request.cross_repo,
            now,
        )?;
        neighbors.sort();
        for (edge, other) in neighbors {
            if !edge_filter.is_empty() && !edge_filter.contains(&edge.kind) {
                continue;
            }
            let other_id = node_id(&other);
            if visited.contains(&other_id) {
                if matched.contains_key(&current) && matched.contains_key(&other_id) {
                    edges.insert(edge_id(&edge), edge);
                }
                continue;
            }
            if visited.len() >= MAX_VISIT {
                break;
            }
            visited.insert(other_id.clone());
            parent.insert(other_id.clone(), (current.clone(), edge.clone()));
            walked.insert(other_id.clone(), other.clone());
            queue.push_back((other_id.clone(), dist + 1));
            if node_matches(&other, &start, &node_filter) && matched.len() < limit {
                matched.insert(other_id, other);
                edges.insert(edge_id(&edge), edge);
            }
        }
    }

    let mut reached: Vec<_> = matched.values().cloned().collect();
    reached.sort();
    let mut edge_list: Vec<_> = edges
        .into_values()
        .filter(|edge| {
            matched.contains_key(&(
                edge.src_project.clone(),
                edge.src_kind.clone(),
                edge.src_key.clone(),
            )) && matched.contains_key(&(
                edge.dst_project.clone(),
                edge.dst_kind.clone(),
                edge.dst_key.clone(),
            ))
        })
        .collect();
    edge_list.sort();
    let mut paths = Vec::new();
    for node in &reached {
        if node.project == start.project && node.kind == start.kind && node.key == start.key {
            continue;
        }
        if let Some(path) = reconstruct(&start, node, &walked, &parent) {
            paths.push(path);
        }
    }
    paths.sort_by(|a, b| {
        a.nodes
            .len()
            .cmp(&b.nodes.len())
            .then_with(|| path_key(a).cmp(&path_key(b)))
    });
    Ok(TraverseReport {
        start,
        depth,
        cross_repo: request.cross_repo,
        nodes: reached,
        edges: edge_list,
        paths,
    })
}

fn prepare_cross_repo(db: &Connection, project: &str, now: i64) -> Result<()> {
    for peer in crate::graph_cross::registered_projects(db)? {
        if peer == project {
            continue;
        }
        let root = Path::new(&peer);
        if root.is_dir() {
            ensure_synced(db, &peer, root, now)?;
        }
    }
    crate::graph_cross::link_registered(db, now)?;
    Ok(())
}

pub fn anchored(
    db: &Connection,
    project: &str,
    path: Option<&str>,
    stable_id: Option<&str>,
    symbol: Option<&str>,
    active_only: bool,
    now: i64,
) -> Result<Vec<AnchoredMemory>> {
    ensure!(
        path.is_some() || stable_id.is_some() || symbol.is_some(),
        "provide a file path, stable_id, or symbol"
    );
    if !table_exists(db, "memory_locus")? {
        return Ok(Vec::new());
    }
    let mut sql = format!(
        "{SCOPED}
         SELECT m.id, m.kind, m.status, m.content, l.path, l.stable_id, l.symbol_name
         FROM memory_locus l JOIN scoped m ON m.id=l.memory_id
         WHERE m.project=?1"
    );
    if active_only {
        sql.push_str(" AND m.status='active'");
    }
    if path.is_some() {
        sql.push_str(" AND l.path=?3");
    } else {
        sql.push_str(" AND ?3=?3");
    }
    if stable_id.is_some() {
        sql.push_str(" AND l.stable_id=?4");
    } else {
        sql.push_str(" AND ?4=?4");
    }
    if symbol.is_some() {
        sql.push_str(" AND (l.symbol_name=?5 OR l.stable_id=?5)");
    } else {
        sql.push_str(" AND ?5=?5");
    }
    sql.push_str(" ORDER BY m.id, l.path, l.stable_id, l.symbol_name");
    let mut stmt = db.prepare(&sql)?;
    let rows = stmt.query_map(
        params![
            project,
            now,
            path.unwrap_or(""),
            stable_id.unwrap_or(""),
            symbol.unwrap_or("")
        ],
        |row| {
            Ok(AnchoredMemory {
                memory_id: row.get(0)?,
                kind: json_text(row.get::<_, String>(1)?),
                state: json_text(row.get::<_, String>(2)?),
                content: row.get(3)?,
                path: row.get(4)?,
                stable_id: row.get(5)?,
                symbol_name: row.get(6)?,
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn memory_kind(kind: &str) -> bool {
    matches!(kind, "memory" | "decision")
}

fn node_matches(node: &GraphNode, start: &GraphNode, filter: &BTreeSet<String>) -> bool {
    filter.is_empty()
        || (node.kind == start.kind && node.key == start.key)
        || filter.contains(&node.kind)
}

fn node_visible(
    db: &Connection,
    home: &str,
    project: &str,
    node: &GraphNode,
    now: i64,
) -> Result<bool> {
    if !memory_kind(&node.kind) {
        return Ok(true);
    }
    let Ok(id) = node.key.parse::<i64>() else {
        return Ok(false);
    };
    if memory_active(db, project, id, now)? {
        return Ok(true);
    }
    if project != home {
        return Ok(false);
    }
    crate::distill::distilled_pending_visible(db, project, id, now)
}

fn resolve_start(db: &Connection, project: &str, request: &TraverseRequest) -> Result<GraphNode> {
    if let Some(stable_id) = request.stable_id.as_deref().filter(|s| !s.is_empty()) {
        if let Some(node) = load_node(db, project, "code_symbol", stable_id)? {
            return Ok(node);
        }
        anyhow::bail!("unknown code_symbol stable_id {stable_id}");
    }
    if let (Some(path), Some(name)) = (
        request.path.as_deref().filter(|s| !s.is_empty()),
        request.name.as_deref().filter(|s| !s.is_empty()),
    ) {
        if let Some(node) = lookup_symbol(db, project, Some(path), Some(name), None)? {
            return Ok(node);
        }
        anyhow::bail!("unknown code_symbol {path} {name}");
    }
    if let Some(path) = request.path.as_deref().filter(|s| !s.is_empty())
        && request.kind.as_deref().unwrap_or("file") == "file"
        && request.key.is_none()
    {
        if let Some(node) = load_node(db, project, "file", path)? {
            return Ok(node);
        }
        anyhow::bail!("unknown file {path}");
    }
    let kind = request
        .kind
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("provide kind+key, stable_id, or path+name"))?;
    let key = request
        .key
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("provide kind+key, stable_id, or path+name"))?;
    load_node(db, project, kind, key)?.ok_or_else(|| anyhow::anyhow!("unknown {kind} {key}"))
}

fn lookup_symbol(
    db: &Connection,
    project: &str,
    path: Option<&str>,
    name: Option<&str>,
    stable_id: Option<&str>,
) -> Result<Option<GraphNode>> {
    if let Some(stable_id) = stable_id {
        return load_node(db, project, "code_symbol", stable_id);
    }
    let mut stmt = db.prepare(
        "SELECT key, label, path, name FROM graph_node
         WHERE project=?1 AND kind='code_symbol'
           AND (?2='' OR path=?2)
           AND (?3='' OR name=?3 OR label=?3)
         ORDER BY key",
    )?;
    let mut rows = stmt.query(params![project, path.unwrap_or(""), name.unwrap_or("")])?;
    if let Some(row) = rows.next()? {
        return Ok(Some(GraphNode {
            project: project.into(),
            kind: "code_symbol".into(),
            key: row.get(0)?,
            label: row.get(1)?,
            path: row.get(2)?,
            name: row.get(3)?,
        }));
    }
    Ok(None)
}

pub(super) fn load_node(
    db: &Connection,
    project: &str,
    kind: &str,
    key: &str,
) -> Result<Option<GraphNode>> {
    Ok(db
        .query_row(
            "SELECT project, kind, key, label, path, name FROM graph_node
             WHERE project=? AND kind=? AND key=?",
            params![project, kind, key],
            |row| {
                Ok(GraphNode {
                    project: row.get(0)?,
                    kind: row.get(1)?,
                    key: row.get(2)?,
                    label: row.get(3)?,
                    path: row.get(4)?,
                    name: row.get(5)?,
                })
            },
        )
        .optional()?)
}

fn neighbors(
    db: &Connection,
    home: &str,
    project: &str,
    kind: &str,
    key: &str,
    cross_repo: bool,
    now: i64,
) -> Result<Vec<(GraphEdge, GraphNode)>> {
    let mut out = Vec::new();
    let mut stmt = db.prepare(
        "SELECT src_kind, src_key, dst_kind, dst_key, kind, provenance, created_at, updated_at
         FROM graph_edge
         WHERE project=? AND ((src_kind=? AND src_key=?) OR (dst_kind=? AND dst_key=?))
         ORDER BY kind, src_kind, src_key, dst_kind, dst_key",
    )?;
    let rows = stmt.query_map(params![project, kind, key, kind, key], |row| {
        Ok(GraphEdge {
            src_project: project.into(),
            src_kind: row.get(0)?,
            src_key: row.get(1)?,
            dst_project: project.into(),
            dst_kind: row.get(2)?,
            dst_key: row.get(3)?,
            kind: row.get(4)?,
            provenance: row.get(5)?,
            created_at: row.get(6)?,
            updated_at: row.get(7)?,
        })
    })?;
    for edge in rows {
        let edge = edge?;
        let (other_kind, other_key) = if edge.src_kind == kind && edge.src_key == key {
            (edge.dst_kind.clone(), edge.dst_key.clone())
        } else {
            (edge.src_kind.clone(), edge.src_key.clone())
        };
        if let Some(node) = load_node(db, project, &other_kind, &other_key)?
            && node_visible(db, home, project, &node, now)?
        {
            out.push((edge, node));
        }
    }
    if cross_repo {
        out.extend(cross_neighbors(db, home, project, kind, key, now)?);
    }
    Ok(out)
}

fn cross_neighbors(
    db: &Connection,
    home: &str,
    project: &str,
    kind: &str,
    key: &str,
    now: i64,
) -> Result<Vec<(GraphEdge, GraphNode)>> {
    if !table_exists(db, "graph_cross_edge")? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut stmt = db.prepare(
        "SELECT src_project, src_kind, src_key, dst_project, dst_kind, dst_key, kind, provenance, created_at, updated_at
         FROM graph_cross_edge
         WHERE (src_project=? AND src_kind=? AND src_key=?)
            OR (dst_project=? AND dst_kind=? AND dst_key=?)
         ORDER BY kind, src_project, src_key, dst_project, dst_key",
    )?;
    let rows = stmt.query_map(params![project, kind, key, project, kind, key], |row| {
        Ok(GraphEdge {
            src_project: row.get(0)?,
            src_kind: row.get(1)?,
            src_key: row.get(2)?,
            dst_project: row.get(3)?,
            dst_kind: row.get(4)?,
            dst_key: row.get(5)?,
            kind: row.get(6)?,
            provenance: row.get(7)?,
            created_at: row.get(8)?,
            updated_at: row.get(9)?,
        })
    })?;
    for edge in rows {
        let edge = edge?;
        let (other_project, other_kind, other_key) =
            if edge.src_project == project && edge.src_kind == kind && edge.src_key == key {
                (
                    edge.dst_project.clone(),
                    edge.dst_kind.clone(),
                    edge.dst_key.clone(),
                )
            } else {
                (
                    edge.src_project.clone(),
                    edge.src_kind.clone(),
                    edge.src_key.clone(),
                )
            };
        if let Some(node) = load_node(db, &other_project, &other_kind, &other_key)?
            && node_visible(db, home, &other_project, &node, now)?
        {
            out.push((edge, node));
        }
    }
    Ok(out)
}

type NodeId = (String, String, String);
type EdgeId = (String, String, String, String, String, String, String);
type Parents = BTreeMap<NodeId, (NodeId, GraphEdge)>;

fn node_id(node: &GraphNode) -> NodeId {
    (node.project.clone(), node.kind.clone(), node.key.clone())
}

fn reconstruct(
    start: &GraphNode,
    target: &GraphNode,
    nodes: &BTreeMap<NodeId, GraphNode>,
    parent: &Parents,
) -> Option<GraphPath> {
    let mut walk = vec![target.clone()];
    let mut edges = Vec::new();
    let mut current = node_id(target);
    let start_id = node_id(start);
    let mut guard = 0;
    while current != start_id {
        let (prev, edge) = parent.get(&current)?;
        edges.push(edge.clone());
        walk.push(nodes.get(prev)?.clone());
        current = prev.clone();
        guard += 1;
        if guard > MAX_DEPTH + 1 {
            return None;
        }
    }
    walk.reverse();
    edges.reverse();
    Some(GraphPath { nodes: walk, edges })
}

fn path_key(path: &GraphPath) -> String {
    path.nodes
        .iter()
        .map(|node| format!("{}:{}:{}", node.project, node.kind, node.key))
        .collect::<Vec<_>>()
        .join(">")
}

fn edge_id(edge: &GraphEdge) -> EdgeId {
    (
        edge.src_project.clone(),
        edge.src_kind.clone(),
        edge.src_key.clone(),
        edge.dst_project.clone(),
        edge.dst_kind.clone(),
        edge.dst_key.clone(),
        edge.kind.clone(),
    )
}
