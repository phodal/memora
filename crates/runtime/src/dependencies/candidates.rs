use super::*;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

#[derive(Clone)]
struct Node {
    id: i64,
    anchor: CodeLocus,
    first: usize,
    last: usize,
}
fn node(r: &rusqlite::Row<'_>) -> rusqlite::Result<Node> {
    Ok(Node {
        id: r.get(0)?,
        anchor: CodeLocus {
            path: r.get(1)?,
            file_digest: r.get(2)?,
            stable_id: r.get(3)?,
            symbol_name: r.get(4)?,
            body_hash: r.get(5)?,
            signature: r.get(6)?,
        },
        first: r.get::<_, u32>(7)? as usize,
        last: r.get::<_, u32>(8)? as usize,
    })
}
const FIELDS: &str =
    "s.id,f.path,f.digest,s.stable_id,s.qualified,s.body_hash,s.signature,s.first_line,s.last_line";

struct Edge {
    target: Node,
    source: Node,
    line: usize,
    resolution: String,
    confidence: f64,
    returned: bool,
    lexical: bool,
}

// One additional, explicitly tentative lead from a directly used import.
// A class constructor or dynamically dispatched method may have no resolved
// edge. Match the claim to actual operations in that module, never to a diff.
fn module_lead(store: &MemoryStore, caller: &Node, claim: &str) -> Result<Option<Edge>> {
    let sql = format!(
        "SELECT DISTINCT {FIELDS},op.name,c.line FROM code_symbol root
      JOIN code_symbol nested ON nested.file=root.file AND nested.first_line>=root.first_line AND nested.last_line<=root.last_line
      JOIN code_call c ON c.caller=nested.id
      JOIN code_import i ON i.file=root.file AND i.local=c.name AND i.target IS NOT NULL
      JOIN code_file f ON f.id=i.target AND f.project=?2
      JOIN code_symbol s ON s.file=f.id AND s.is_test=0
      JOIN code_call op ON op.caller=s.id
      WHERE root.id=?1 AND s.stable_id<>'' AND s.body_hash<>'' ORDER BY f.path,s.first_line,op.name,c.line LIMIT 512"
    );
    let mut q = store.connection().prepare(&sql)?;
    let mut best = None;
    let mut high = 0;
    let claim = claim.to_lowercase();
    for row in q.query_map(params![caller.id, store.project()], |r| {
        Ok((
            node(r)?,
            r.get::<_, String>(9)?,
            r.get::<_, u32>(10)? as usize,
        ))
    })? {
        let (target, op, line) = row?;
        let terms = op
            .split('_')
            .filter(|w| w.len() >= 4 && claim.contains(&w.to_lowercase()))
            .collect::<HashSet<_>>();
        if terms.is_empty() {
            continue;
        }
        let name = target.anchor.symbol_name.to_lowercase();
        let overlaps = name
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 4 && claim.contains(w))
            .count();
        let score = terms.len() * 100
            + overlaps * 20
            + 20usize.saturating_sub(target.last.saturating_sub(target.first));
        if score > high {
            high = score;
            best = Some(Edge {
                target,
                source: caller.clone(),
                line,
                resolution: "import".into(),
                confidence: 0.25,
                returned: false,
                lexical: true,
            });
        }
    }
    Ok(best)
}

// Rust's self::module imports in standalone files can have a local name
// but no linked target (e.g. a project lacking Cargo metadata). Offer only
// a unique top-level function with an exact relative module and import.
fn import_target(store: &MemoryStore, source: &Node, name: &str) -> Result<Option<Node>> {
    if !source.anchor.path.ends_with(".rs") {
        return Ok(None);
    }
    let parent = Path::new(&source.anchor.path)
        .parent()
        .unwrap_or(Path::new(""));
    let mut q = store.connection().prepare(&format!(
        "SELECT {FIELDS} FROM code_symbol root JOIN code_import i ON root.file=i.file
        JOIN code_symbol s ON s.name=i.original AND s.qualified=s.name
        JOIN code_file f ON f.id=s.file AND f.project=?2
        WHERE root.id=?1 AND i.local=?3 AND i.module LIKE 'self::%'
        AND f.path IN (?4||replace(substr(i.module,7),'::','/')||'.rs',
                       ?4||replace(substr(i.module,7),'::','/')||'/mod.rs')
        AND s.kind='function' LIMIT 2"
    ))?;
    let prefix = if parent.as_os_str().is_empty() {
        String::new()
    } else {
        format!("{}/", parent.display())
    };
    let found = q
        .query_map(params![source.id, store.project(), name, prefix], node)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(match found.as_slice() {
        [n] => Some(n.clone()),
        _ => None,
    })
}

fn outgoing(
    store: &MemoryStore,
    source: &Node,
    gaps: &mut BTreeSet<&'static str>,
) -> Result<Vec<Edge>> {
    let sql = format!(
        "SELECT {FIELDS},c.line,c.resolution,c.confidence,c.returned,c.name,c.receiver
      FROM code_symbol root
      JOIN code_symbol caller ON caller.file=root.file AND caller.first_line>=root.first_line AND caller.last_line<=root.last_line
      JOIN code_call c ON c.caller=caller.id
      LEFT JOIN code_symbol s ON s.id=c.target
      LEFT JOIN code_file f ON s.file=f.id AND f.project=?2
      WHERE root.id=?1 ORDER BY c.returned DESC,c.confidence DESC,c.line,c.col,c.name LIMIT 65"
    );
    let mut q = store.connection().prepare(&sql)?;
    let mut rows = q.query(params![source.id, store.project()])?;
    let mut edges = Vec::new();
    let mut seen = HashSet::new();
    let mut n = 0;
    while let Some(r) = rows.next()? {
        n += 1;
        if n > 64 {
            gaps.insert("edge_limit");
            break;
        }
        let (target, resolution, confidence) = if r.get::<_, Option<String>>(1)?.is_some() {
            (
                node(r)?,
                r.get::<_, Option<String>>(10)?.unwrap_or_default(),
                r.get::<_, Option<f64>>(11)?.unwrap_or_default(),
            )
        } else {
            gaps.insert("unresolved_call");
            if !r.get::<_, String>(14)?.is_empty() {
                continue;
            }
            let Some(target) = import_target(store, source, &r.get::<_, String>(13)?)? else {
                continue;
            };
            (target, "relative_import".to_owned(), 0.75)
        };
        if confidence < 0.75
            || target.anchor.stable_id.is_empty()
            || target.anchor.body_hash.is_empty()
        {
            gaps.insert("weak_or_ambiguous_call");
            continue;
        }
        if seen.insert(target.id) {
            edges.push(Edge {
                target,
                source: source.clone(),
                line: r.get::<_, u32>(9)? as usize,
                resolution,
                confidence,
                returned: r.get(12)?,
                lexical: false,
            });
        }
    }
    Ok(edges)
}

pub(super) fn discover(
    store: &MemoryStore,
    claim: &str,
    all: &[CodeLocus],
    p: &mut Preview,
    stamp: &mut blake3::Hasher,
) -> Result<()> {
    let mut ranked = BTreeMap::new();
    let mut query = store.connection().prepare(&format!(
        "SELECT {FIELDS} FROM code_symbol s JOIN code_file f ON f.id=s.file
        WHERE f.project=?1 AND f.path=?2 AND s.stable_id=?3 AND s.stable_id<>'' LIMIT 2"
    ))?;
    if p.entries.len() > 8 {
        p.gaps.insert("entry_limit");
    }
    for entry in p.entries.iter().take(8) {
        let roots = query
            .query_map(params![store.project(), entry.path, entry.stable_id], node)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let [root] = roots.as_slice() else {
            p.gaps.insert("unresolved_entry");
            continue;
        };
        if entry.body_hash.is_empty() || entry.body_hash != root.anchor.body_hash {
            p.gaps.insert("entry_changed");
            continue;
        }
        let first = outgoing(store, root, &mut p.gaps)?;
        if first.len() > 8 {
            p.gaps.insert("second_hop_limit");
        }
        let mut edges = vec![];
        for edge in first.iter().filter(|e| e.target.id != root.id).take(8) {
            edges.extend(outgoing(store, &edge.target, &mut p.gaps)?);
        }
        edges.extend(first);
        edges.extend(module_lead(store, root, claim)?);
        let sites = std::iter::once((
            entry.path.as_str(),
            root.anchor.file_digest.as_str(),
            root.first,
        ))
        .chain(edges.iter().flat_map(|e| {
            [
                (
                    e.source.anchor.path.as_str(),
                    e.source.anchor.file_digest.as_str(),
                    e.line,
                ),
                (
                    e.target.anchor.path.as_str(),
                    e.target.anchor.file_digest.as_str(),
                    e.target.first,
                ),
            ]
        }));
        let visible = memora_code::indexed_source_lines(Path::new(store.project()), sites)?;
        if !visible.contains_key(&entry.path) {
            p.gaps.insert("refresh_index_or_check_visibility");
            continue;
        }
        stamp.update(root.anchor.file_digest.as_bytes());
        for edge in edges {
            let target = edge.target.anchor;
            if all.iter().any(|e| {
                e.stable_id == target.stable_id
                    || (e.path == target.path && e.symbol_name == target.symbol_name)
            }) {
                continue;
            }
            let Some(site) = visible
                .get(&edge.source.anchor.path)
                .and_then(|lines| lines.get(&edge.line))
            else {
                p.gaps.insert("refresh_index_or_check_visibility");
                continue;
            };
            if !visible.contains_key(&target.path) {
                p.gaps.insert("refresh_index_or_check_visibility");
                continue;
            }
            stamp.update(edge.source.anchor.file_digest.as_bytes());
            let direct = edge.source.id == root.id;
            let control = edge.returned
                || ["return ", "if ", "raise ", "throw ", "?"]
                    .iter()
                    .any(|part| site.contains(part));
            let (score, relation) = if edge.lexical {
                (55, "imported_module_claim_match")
            } else if edge.resolution == "relative_import" {
                (70, "relative_import_match")
            } else if direct && control {
                (100, "direct_control_call")
            } else if control {
                (85, "indirect_control_call")
            } else if direct {
                (65, "direct_call")
            } else {
                (60, "indirect_call")
            };
            let score = score + usize::from(edge.resolution == "explicit_import");
            let suggestion = Suggestion {
                origin: entry.stable_id.clone(),
                caller_path: edge.source.anchor.path,
                line: edge.line,
                relation,
                confidence: edge.confidence,
                locus: target,
            };
            ranked
                .entry(suggestion.locus.stable_id.clone())
                .and_modify(|(old, prior): &mut (usize, Suggestion)| {
                    if score > *old {
                        *old = score;
                        *prior = suggestion.clone();
                    }
                })
                .or_insert((score, suggestion));
        }
    }
    let mut list = ranked.into_values().collect::<Vec<_>>();
    list.sort_by_key(|(score, s)| (std::cmp::Reverse(*score), s.line));
    // Keep the best two resolved edges. When dispatch is incomplete,
    // reserve one slot for a different evidence source. A module match
    // never claims to be a call or supersedes a stronger match to that ID.
    if p.gaps.contains("unresolved_call")
        && let Some(i) = list
            .iter()
            .position(|(_, s)| s.relation == "imported_module_claim_match")
        && i >= 3
    {
        list.swap(2, i);
    }
    p.suggestions = list.into_iter().take(3).map(|(_, s)| s).collect();
    Ok(())
}
