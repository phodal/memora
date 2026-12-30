//! Read-only dependency suggestions for code-anchored memories.
//!
//! Suggestions are derived from the current project's resolved code graph. They
//! never change memory state. A caller must explicitly bind the returned loci
//! before they participate in applicability checks.

use crate::MemoraService;
use anyhow::Result;
#[cfg(feature = "code")]
use rusqlite::OptionalExtension;
use serde::Serialize;
#[cfg(feature = "code")]
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Debug, Serialize)]
pub struct DependencySuggestion {
    pub path: String,
    pub stable_id: String,
    pub symbol_name: String,
    pub qualified: String,
    pub line: usize,
    pub relation: String,
    pub depth: usize,
    pub confidence: f32,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct DependencyRecommendation {
    pub entry: Vec<DependencySuggestion>,
    pub suggestions: Vec<DependencySuggestion>,
    pub unresolved: Vec<String>,
}

#[derive(Clone)]
#[cfg_attr(not(feature = "code"), allow(dead_code))]
struct Root {
    id: i64,
    path: String,
    stable_id: String,
    symbol: String,
    qualified: String,
    digest: String,
}

#[derive(Clone)]
#[cfg_attr(not(feature = "code"), allow(dead_code))]
struct Edge {
    target: i64,
    line: usize,
    relation: String,
    confidence: f32,
}

/// Recommend up to `limit` direct or one-hop transitive dependencies for a
/// memory's currently bound loci.
pub fn recommend_for_memory(
    service: &MemoraService,
    memory_id: i64,
    limit: usize,
) -> Result<DependencyRecommendation> {
    let loci = service.loci(memory_id)?;
    if loci.is_empty() {
        return Ok(DependencyRecommendation::default());
    }
    let mut roots = Vec::new();
    let mut unresolved = Vec::new();
    for locus in loci {
        let found = find_roots(service, &locus.path, &locus.stable_id, &locus.symbol_name)?;
        if found.is_empty() {
            unresolved.push(format!("{}#{}", locus.path, locus.symbol_name));
        } else if found.len() > 1 && locus.stable_id.is_empty() {
            unresolved.push(format!(
                "ambiguous entry {}#{} resolved to {} symbols",
                locus.path,
                locus.symbol_name,
                found.len()
            ));
        }
        roots.extend(found);
    }
    recommend_roots(service, roots, unresolved, limit)
}

/// Recommend dependencies for an explicit project-relative path and symbol.
pub fn recommend_for_locus(
    service: &MemoraService,
    path: &str,
    stable_id: Option<&str>,
    symbol_name: Option<&str>,
    limit: usize,
) -> Result<DependencyRecommendation> {
    let roots = find_roots(
        service,
        path,
        stable_id.unwrap_or_default(),
        symbol_name.unwrap_or_default(),
    )?;
    let mut unresolved = Vec::new();
    if roots.is_empty() {
        unresolved.push(format!("{}#{}", path, symbol_name.unwrap_or_default()));
    } else if roots.len() > 1 && stable_id.unwrap_or_default().is_empty() {
        unresolved.push(format!(
            "ambiguous entry {}#{} resolved to {} symbols",
            path,
            symbol_name.unwrap_or_default(),
            roots.len()
        ));
    }
    recommend_roots(service, roots, unresolved, limit)
}

fn find_roots(
    service: &MemoraService,
    path: &str,
    stable_id: &str,
    symbol: &str,
) -> Result<Vec<Root>> {
    #[cfg(not(feature = "code"))]
    {
        let _ = (service, path, stable_id, symbol);
        return Ok(Vec::new());
    }
    #[cfg(feature = "code")]
    {
        if !crate::graph::table_exists(service.connection(), "code_symbol")? {
            return Ok(Vec::new());
        }
        let mut stmt = service.connection().prepare(
            "SELECT s.id,f.path,s.stable_id,s.name,s.qualified,f.digest
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=?1 AND f.path=?2
               AND ((?3 != '' AND s.stable_id=?3)
                 OR (?3 = '' AND ?4 != '' AND (s.name=?4 OR s.qualified=?4)))
             ORDER BY s.first_line,s.id LIMIT 8",
        )?;
        let rows = stmt.query_map(
            rusqlite::params![service.project(), path, stable_id, symbol],
            |r| {
                Ok(Root {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    stable_id: r.get(2)?,
                    symbol: r.get(3)?,
                    qualified: r.get(4)?,
                    digest: r.get(5)?,
                })
            },
        )?;
        let mut roots = Vec::new();
        for row in rows {
            let root = row?;
            if current_file(service.project(), &root.path, &root.digest) {
                roots.push(root);
            }
        }
        Ok(roots)
    }
}

fn recommend_roots(
    service: &MemoraService,
    roots: Vec<Root>,
    unresolved: Vec<String>,
    limit: usize,
) -> Result<DependencyRecommendation> {
    if roots.is_empty() {
        return Ok(DependencyRecommendation {
            entry: Vec::new(),
            suggestions: Vec::new(),
            unresolved,
        });
    }
    #[cfg(not(feature = "code"))]
    {
        let _ = (service, limit);
        return Ok(DependencyRecommendation {
            entry: Vec::new(),
            suggestions: Vec::new(),
            unresolved,
        });
    }
    #[cfg(feature = "code")]
    {
        let mut entry = Vec::new();
        for root in &roots {
            entry.push(DependencySuggestion {
                path: root.path.clone(),
                stable_id: root.stable_id.clone(),
                symbol_name: root.symbol.clone(),
                qualified: root.qualified.clone(),
                line: 0,
                relation: "entry".into(),
                depth: 0,
                confidence: 1.0,
                reason: "memory locus entry".into(),
            });
        }

        let mut queue = VecDeque::new();
        let mut seen = HashSet::new();
        for root in &roots {
            queue.push_back((root.id, 0usize));
            seen.insert(root.id);
        }
        let entries = seen.clone();
        let mut candidates: HashMap<i64, DependencySuggestion> = HashMap::new();
        while let Some((source, depth)) = queue.pop_front() {
            if depth >= 2 {
                continue;
            }
            for edge in outgoing_edges(service, source)? {
                if entries.contains(&edge.target) {
                    continue;
                }
                let next_depth = depth + 1;
                let Some(target) = target_symbol(service, edge.target)? else {
                    continue;
                };
                let confidence = (edge.confidence * (1.0 - depth as f32 * 0.15)).clamp(0.0, 1.0);
                let reason = if edge.relation == "call" {
                    if next_depth == 1 {
                        "direct call from the entry"
                    } else {
                        "transitive call through a resolved dependency"
                    }
                } else if next_depth == 1 {
                    "resolved code relation from the entry"
                } else {
                    "transitive resolved code relation"
                };
                let suggestion = DependencySuggestion {
                    path: target.0,
                    stable_id: target.1,
                    symbol_name: target.2,
                    qualified: target.3,
                    line: edge.line,
                    relation: edge.relation,
                    depth: next_depth,
                    confidence,
                    reason: reason.into(),
                };
                let replace = candidates.get(&edge.target).is_none_or(|old| {
                    (suggestion.confidence, std::cmp::Reverse(suggestion.depth))
                        > (old.confidence, std::cmp::Reverse(old.depth))
                });
                if replace {
                    candidates.insert(edge.target, suggestion);
                }
                if seen.insert(edge.target) {
                    queue.push_back((edge.target, next_depth));
                }
            }
        }
        let mut suggestions = candidates.into_values().collect::<Vec<_>>();
        suggestions.sort_by(|a, b| {
            b.confidence
                .total_cmp(&a.confidence)
                .then(a.depth.cmp(&b.depth))
                .then(a.path.cmp(&b.path))
                .then(a.symbol_name.cmp(&b.symbol_name))
                .then(a.stable_id.cmp(&b.stable_id))
        });
        suggestions.truncate(limit.clamp(1, 3));
        Ok(DependencyRecommendation {
            entry,
            suggestions,
            unresolved,
        })
    }
}

#[cfg(feature = "code")]
fn outgoing_edges(service: &MemoraService, source: i64) -> Result<Vec<Edge>> {
    let mut edges = Vec::new();
    let mut calls = service.connection().prepare(
        "SELECT target,line,coalesce(confidence,0.55)
         FROM code_call WHERE caller=?1 AND target IS NOT NULL
         ORDER BY confidence DESC,line LIMIT 16",
    )?;
    for row in calls.query_map([source], |r| {
        Ok(Edge {
            target: r.get(0)?,
            line: r.get::<_, i64>(1)? as usize,
            relation: "call".into(),
            confidence: r.get::<_, f32>(2)?.clamp(0.0, 1.0),
        })
    })? {
        edges.push(row?);
    }
    let mut relations = service.connection().prepare(
        "SELECT target,line,kind,coalesce(confidence,0.55)
         FROM code_rel WHERE src=?1 AND target IS NOT NULL
           AND kind NOT IN ('SIMILAR_TO','OVERRIDES')
         ORDER BY confidence DESC,line LIMIT 16",
    )?;
    for row in relations.query_map([source], |r| {
        Ok(Edge {
            target: r.get(0)?,
            line: r.get::<_, i64>(1)? as usize,
            relation: format!("relation:{}", r.get::<_, String>(2)?),
            confidence: r.get::<_, f32>(3)?.clamp(0.0, 1.0) * 0.9,
        })
    })? {
        edges.push(row?);
    }
    Ok(edges)
}

#[cfg(feature = "code")]
fn target_symbol(
    service: &MemoraService,
    id: i64,
) -> Result<Option<(String, String, String, String)>> {
    let target = service
        .connection()
        .query_row(
            "SELECT f.path,s.stable_id,s.name,s.qualified,f.digest
             FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE s.id=?1 AND f.project=?2",
            rusqlite::params![id, service.project()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    Ok(target.and_then(|(path, stable, name, qualified, digest)| {
        current_file(service.project(), &path, &digest).then_some((path, stable, name, qualified))
    }))
}

#[cfg(feature = "code")]
fn current_file(project: &str, path: &str, expected: &str) -> bool {
    let file = std::path::Path::new(project).join(path);
    std::fs::read_to_string(file)
        .is_ok_and(|source| format!("v8:{}", blake3::hash(source.as_bytes()).to_hex()) == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_memory_returns_no_suggestions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let service = MemoraService::open(":memory:", dir.path())?;
        let result = recommend_for_memory(&service, 42, 3)?;
        assert!(result.suggestions.is_empty());
        let preview = recommend_for_locus(&service, "worker.rs", None, Some("work"), 3)?;
        assert_eq!(preview.unresolved, ["worker.rs#work"]);
        Ok(())
    }
}
