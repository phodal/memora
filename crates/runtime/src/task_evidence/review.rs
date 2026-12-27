//! Pinned review inputs. History comes from immutable Git objects; Domain IR
//! relationships remain reviewable evidence and never assert compliance.
use super::{Anchor, Candidate, EvidenceRef, EvidenceSource, digest, source_current};
use anyhow::{Context, Result, ensure};
use memora_code::{CodeIndex, GitRepo};
use memora_knowledge::{
    Direction, KnowledgeStore, Modality, Node, NodeKind, QueryMode, Relation, expand_filtered,
    templates,
};
use serde::Serialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};

const CHANGES: usize = 12;
const CALLERS_PER_SYMBOL: usize = 4;

#[derive(Clone, Serialize)]
pub(super) struct ReviewScope {
    base: String,
    changed_symbols: usize,
    omitted_changes: usize,
    /// A retrieval result, not an automated approval or compliance verdict.
    conclusion: &'static str,
}

struct Changed {
    path: String,
    name: String,
    anchor: usize,
    kind: String,
    provenance: &'static str,
    confidence: f64,
    id: Option<String>,
}

pub(super) struct ReviewPlan {
    scope: ReviewScope,
    changes: Vec<Changed>,
    code_items: Vec<Candidate>,
    paths: Vec<String>,
    allowed: HashSet<String>,
    head: String,
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit())
}

fn safe(value: &str) -> bool {
    !value.is_empty() && !memora_storage::sensitive(value)
}

pub(super) fn discovery_text(blob: &str, start: usize, end: usize) -> Option<String> {
    if end.checked_sub(start)? >= 192 {
        return None;
    }
    line_text(blob, start, end)
}

// Packing can coalesce adjacent ranges beyond the discovery window.
// Verify the exact inclusive span, including its last line.
fn line_text(blob: &str, start: usize, end: usize) -> Option<String> {
    let len = end.checked_sub(start)?.checked_add(1)?;
    let skip = start.checked_sub(1)?;
    let lines = blob.lines().skip(skip).take(len).collect::<Vec<_>>();
    (lines.len() == len).then(|| lines.join("\n"))
}

pub(super) fn checked_blob(repo: &GitRepo, head: &str, path: &str) -> Result<Option<String>> {
    let Some(blob) = repo.blob(head, path)? else {
        return Ok(None);
    };
    let file = repo.root().join(path);
    Ok((file.canonicalize().ok().as_deref() == Some(file.as_path())
        && file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() == blob.len() as u64)
        && !memora_storage::sensitive(&blob)
        && std::fs::read_to_string(file).is_ok_and(|source| source == blob))
    .then_some(blob))
}

fn cached_blob<'a>(
    blobs: &'a mut HashMap<String, Option<String>>,
    repo: &GitRepo,
    head: &str,
    path: &str,
) -> Result<Option<&'a str>> {
    use std::collections::hash_map::Entry;
    let entry = match blobs.entry(path.to_owned()) {
        Entry::Occupied(v) => v.into_mut(),
        Entry::Vacant(v) => v.insert(checked_blob(repo, head, path)?),
    };
    Ok(entry.as_deref())
}

impl ReviewPlan {
    pub(super) fn prepare(
        repo: &GitRepo,
        index: &CodeIndex<'_>,
        base: &str,
        head: &str,
    ) -> Result<Self> {
        ensure!(
            oid(base) && oid(head),
            "review requires full base and HEAD commit IDs"
        );
        let base = repo.resolve(base)?;
        ensure!(
            repo.is_ancestor(&base, head)?,
            "review base must be an ancestor of HEAD"
        );
        ensure!(
            repo.tracked_checkout_clean()?,
            "review requires a clean tracked checkout"
        );
        let allowed = repo.evidence_paths()?;
        let changes = index.diff_change(&base, head)?;
        let mut omitted_changes = 0;
        let mut selections = Vec::new();
        let mut paths = Vec::new();
        let mut blobs = HashMap::new();
        for file in changes.files {
            if file.changes.is_empty() {
                // File changed without a recognized semantic symbol change.
                omitted_changes += 1;
            }
            for change in file.changes {
                let path = change.new_path.as_ref().unwrap_or(&file.path);
                let name = change.new_name.as_ref().unwrap_or(&change.name);
                let Some(anchor) = change.after_start_line.filter(|n| *n > 0) else {
                    omitted_changes += 1;
                    continue;
                };
                if selections.len() >= CHANGES
                    || !allowed.contains(path)
                    || !safe(path)
                    || !safe(name)
                    || cached_blob(&mut blobs, repo, head, path)?.is_none()
                {
                    omitted_changes += 1;
                    continue;
                }
                if !paths.contains(path) {
                    paths.push(path.clone());
                }
                selections.push(Changed {
                    path: path.clone(),
                    name: name.clone(),
                    anchor,
                    kind: change.kind,
                    provenance: change.provenance.as_str(),
                    confidence: change.confidence,
                    id: change.stable_id,
                });
            }
        }
        let mut code_items = Vec::new();
        let mut callers = Vec::new();
        for changed in &selections {
            // Do not promote inferred rename/move as new behavior; the change
            // record still states what was matched by the Git diff.
            if !matches!(
                changed.kind.as_str(),
                "signature_changed" | "body_changed" | "added"
            ) {
                continue;
            }
            let graph = index.graph_neighbors_revision(
                head,
                &changed.name,
                Some(&changed.path),
                "CALLS",
                "in",
                1,
            )?;
            let [symbol] = graph.definitions.as_slice() else {
                continue;
            };
            if changed.id.as_deref() != Some(symbol.id.as_str()) {
                continue;
            }
            let text = cached_blob(&mut blobs, repo, head, &symbol.path)?
                .and_then(|blob| discovery_text(blob, symbol.start, symbol.end));
            if let Some(text) = text.filter(|text| text.len() <= 4096 && safe(text)) {
                code_items.push(Candidate {
                    reference: EvidenceRef {
                        provider: EvidenceSource::Code,
                        record: changed.path.clone(),
                        revision: head.into(),
                        digest: Some(digest(&text)),
                        anchor: Anchor::Lines {
                            start: symbol.start,
                            end: symbol.end,
                        },
                    },
                    kind: "changed_symbol".into(),
                    provenance: "git",
                    rank: 0,
                    excerpt: json!({"text":text,"symbol":symbol.id}),
                    handle: None,
                });
            }
            for edge in graph.neighbors.into_iter().take(CALLERS_PER_SYMBOL) {
                let path = edge.symbol.path;
                if !allowed.contains(&path)
                    || !safe(&path)
                    || !safe(&edge.symbol.qualified)
                    || edge.line == 0
                {
                    continue;
                }
                let Some(text) = cached_blob(&mut blobs, repo, head, &path)?
                    .and_then(|b| b.lines().nth(edge.line - 1))
                    .filter(|line| line.len() <= 1024 && safe(line))
                else {
                    continue;
                };
                if !paths.contains(&path) {
                    paths.push(path.clone());
                }
                callers.push(Candidate {
                    reference: EvidenceRef {
                        provider: EvidenceSource::Code,
                        record: path,
                        revision: head.into(),
                        digest: Some(digest(text)),
                        anchor: Anchor::CodeEdge {
                            line: edge.line,
                            from: edge.symbol.id.clone(),
                            to: symbol.id.clone(),
                            relation: edge.relation.clone(),
                        },
                    },
                    kind: if edge.symbol.is_test {
                        "test_call".into()
                    } else {
                        "call".into()
                    },
                    provenance: edge.provenance.as_str(),
                    rank: 0,
                    excerpt: json!({"text":text,"edge":edge.relation,"from":edge.symbol.id,
                        "to":symbol.id,"resolution":edge.resolution,"confidence":edge.confidence}),
                    handle: None,
                });
            }
        }
        code_items.extend(callers);
        Ok(Self {
            scope: ReviewScope {
                base,
                changed_symbols: selections.len(),
                omitted_changes,
                conclusion: "not_evaluated",
            },
            changes: selections,
            code_items,
            paths,
            allowed,
            head: head.into(),
        })
    }

    pub(super) fn scope(&self) -> &ReviewScope {
        &self.scope
    }

    pub(super) fn symbols(&self) -> Vec<String> {
        self.changes.iter().map(|c| c.name.clone()).collect()
    }

    pub(super) fn allowed_path(&self, path: &str) -> bool {
        self.paths.iter().any(|p| p == path)
    }

    pub(super) fn source_query(&self, query: &str) -> String {
        let mut q = query.to_owned();
        for text in self
            .changes
            .iter()
            .map(|change| change.name.as_str())
            .chain(self.paths.iter().map(String::as_str))
        {
            // Paths and names must be single literal terms in the native planner.
            if text.len() + 1 + q.len() <= 4096 && !text.chars().any(char::is_whitespace) {
                q.push(' ');
                q.push_str(text);
            }
        }
        q
    }

    pub(super) fn code_items(&mut self) -> Vec<Candidate> {
        std::mem::take(&mut self.code_items)
    }

    pub(super) fn history(&self, head: &str) -> Vec<Candidate> {
        self.changes
            .iter()
            .map(|change| Candidate {
                reference: EvidenceRef {
                    provider: EvidenceSource::History,
                    record: change
                        .id
                        .clone()
                        .unwrap_or_else(|| format!("{}:{}", change.path, change.name)),
                    revision: head.into(),
                    digest: None,
                    anchor: Anchor::Lines {
                        start: change.anchor,
                        end: change.anchor,
                    },
                },
                kind: format!("change:{}", change.kind),
                provenance: change.provenance,
                rank: 0,
                excerpt: json!({"path":change.path,"symbol":change.name,"base":self.scope.base,
                "change":change.kind,"confidence":change.confidence}),
                handle: None,
            })
            .collect()
    }

    pub(super) fn knowledge(
        &self,
        repo: &GitRepo,
        store: &KnowledgeStore<'_>,
        now: i64,
    ) -> Result<(Vec<Node>, Vec<Relation>, usize)> {
        let mut seeds = Vec::new();
        let rejected = std::cell::RefCell::new(HashSet::new());
        let checks = std::cell::RefCell::new(HashMap::new());
        let current = |node: &Node| {
            if node.memory_id.is_some()
                || node.provenance.origin == memora_knowledge::Origin::Memory
            {
                return false;
            }
            let mut checks = checks.borrow_mut();
            *checks.entry(node.id.clone()).or_insert_with(|| {
                let visible = source_current(repo.root(), node, &self.allowed)
                    && node_is_committed(repo, node, Some(&self.head)).unwrap_or(false)
                    && !memora_storage::sensitive(&node.summary);
                if !visible {
                    rejected.borrow_mut().insert(node.id.clone());
                }
                visible
            })
        };
        for change in &self.changes {
            if !matches!(
                change.kind.as_str(),
                "body_changed" | "signature_changed" | "added"
            ) {
                continue;
            }
            for node in store.by_path_and_name_at(&change.path, &change.name, now)? {
                // A name is insufficient (including homonyms within one file).
                if node.kind == NodeKind::CodeSymbol
                    && change.id.is_some()
                    && node.symbol_id == change.id
                    && current(&node)
                {
                    seeds.push(node.id);
                }
            }
        }
        let graph = expand_filtered(
            store,
            &seeds,
            templates(QueryMode::Impact),
            Direction::Both,
            2,
            false,
            now,
            current,
        )?;
        let nodes = graph
            .nodes
            .into_iter()
            .filter(|node| node.kind != NodeKind::CodeSymbol)
            .collect();
        Ok((nodes, graph.relations, rejected.into_inner().len()))
    }
}

pub(super) fn relation_candidate(relation: Relation) -> Candidate {
    let provenance = match relation.provenance.modality {
        Modality::Hypothesis | Modality::Unknown | Modality::Inferred => "needs_verification",
        Modality::Declared => "declared",
        _ => "extracted",
    };
    Candidate {
        reference: EvidenceRef {
            provider: EvidenceSource::Knowledge,
            record: relation.id,
            revision: relation.digest,
            digest: Some(relation.source_digest),
            anchor: Anchor::Document {
                locator: relation.provenance.source,
            },
        },
        kind: "relation".into(),
        provenance,
        rank: 0,
        // Keep the wire anchor compact. Verification binds the relation ID,
        // revision, source digest, and endpoints, so modality metadata does
        // not need to consume the shared task budget.
        excerpt: json!({"edge":relation.kind,"from":relation.from_id,"to":relation.to_id}),
        handle: None,
    }
}

pub(super) fn verify_relation(
    repo: &GitRepo,
    store: &KnowledgeStore<'_>,
    candidate: &Candidate,
    allowed: &HashSet<String>,
    head: Option<&str>,
    now: i64,
) -> Result<()> {
    let from = candidate.excerpt["from"]
        .as_str()
        .context("missing relation endpoint")?;
    let relation = store
        .adjacent(from, true, false, now)?
        .into_iter()
        .find(|r| r.id == candidate.reference.record)
        .context("Domain IR relation changed during retrieval")?;
    ensure!(
        relation.digest == candidate.reference.revision
            && Some(relation.source_digest.as_str()) == candidate.reference.digest.as_deref(),
        "Domain IR relation changed during retrieval"
    );
    for id in [relation.from_id, relation.to_id] {
        let node = store
            .node_at(&id, now)?
            .context("missing Domain IR endpoint")?;
        ensure!(
            node.provenance.review_state.eligible()
                && source_current(repo.root(), &node, allowed)
                && node_is_committed(repo, &node, head)?,
            "Domain IR endpoint changed during retrieval"
        );
    }
    Ok(())
}

pub(super) fn node_is_committed(repo: &GitRepo, node: &Node, head: Option<&str>) -> Result<bool> {
    let (Some(path), Some(head)) = (&node.path, head) else {
        return Ok(false);
    };
    Ok(repo.blob(head, path)?.is_some_and(|blob| {
        node.source_digest.rsplit(':').next()
            == Some(blake3::hash(blob.as_bytes()).to_hex().as_str())
    }))
}

pub(super) fn verify_excerpt(repo: &GitRepo, head: &str, candidate: &Candidate) -> Result<bool> {
    let Anchor::Lines { start, end } = candidate.reference.anchor else {
        return Ok(false);
    };
    Ok(checked_blob(repo, head, &candidate.reference.record)?
        .and_then(|blob| line_text(&blob, start, end))
        .is_some_and(|text| Some(text.as_str()) == candidate.excerpt.as_str()))
}

#[test]
fn packed_lines_can_exceed_the_symbol_discovery_window() {
    let source = (0..200).map(|n| format!("行 {n}\r\n")).collect::<String>();
    let excerpt = source
        .lines()
        .skip(2)
        .take(193)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(discovery_text(&source, 3, 194).is_some());
    assert!(discovery_text(&source, 3, 195).is_none());
    assert_eq!(line_text(&source, 3, 195), Some(excerpt));
    for (start, end) in [(0, 1), (4, 3), (3, 201), (1, usize::MAX)] {
        assert!(line_text(&source, start, end).is_none());
    }
}
