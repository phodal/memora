//! Offline comparison of reviewed claims. A match is a review question,
//! never a decision to change either memory or its supporting evidence.
mod directive;
use crate::MemoraService;
use anyhow::{Result, ensure};
use directive::{Action, Directive};
use memora_memory::{
    Memory, MemoryStore,
    retrieval::terms,
    store::{READ, SCOPED, memory},
};
use rusqlite::params;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub id: i64,
    pub lhs: i64,
    pub rhs: i64,
    pub relation: String,
    pub suggestion: &'static str,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Signal {
    Positive,
    Negative,
    Keep,
    Replace,
}

struct Claim {
    row: Memory,
    normalized: String,
    terms: BTreeSet<String>,
    negative: bool,
    directive: Option<Directive>,
    conditional: bool,
}

impl Claim {
    fn new(row: Memory) -> Self {
        let normalized = row
            .content
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let words = terms(&normalized);
        let has = |markers: &[&str]| {
            markers.iter().any(|s| {
                if s.bytes().all(|c| c.is_ascii_alphabetic()) {
                    words.contains(*s)
                } else {
                    normalized.contains(s)
                }
            })
        };
        let negative = has(&[
            "never",
            "don't",
            "mustn't",
            "不应",
            "切勿",
            "not",
            "avoid",
            "forbid",
            "禁止",
            "不要",
            "不得",
            "不能",
            "不允许",
            "不可",
        ]);
        let conditional = has(&[
            "if",
            "unless",
            "except",
            "only",
            "otherwise",
            "仅当",
            "除非",
            "例外",
            "仅在",
            "只有",
            "否则",
            "如果",
            "仅限",
            "才可",
            "才允许",
            "但",
        ]);
        Self {
            row,
            directive: Directive::parse(&normalized),
            normalized,
            terms: words,
            negative,
            conditional,
        }
    }
    // Each pair is (this claim's signal, the signal to look up). Only
    // unconditional claims can yield possible_conflict in compare().
    fn signals(&self) -> impl Iterator<Item = (Signal, Signal)> {
        use Signal::*;
        let action = self.directive.as_ref().map(|d| d.action);
        [
            (!self.conditional).then_some(if self.negative {
                (Negative, Positive)
            } else {
                (Positive, Negative)
            }),
            (!self.conditional && !self.negative && action == Some(Action::Keep))
                .then_some((Keep, Replace)),
            (!self.conditional && !self.negative && action == Some(Action::Replace))
                .then_some((Replace, Keep)),
        ]
        .into_iter()
        .flatten()
    }

    fn compare(&self, other: &Self) -> Option<&'static str> {
        if self.row.kind != other.row.kind
            && (self.row.kind == memora_memory::Kind::Episodic
                || other.row.kind == memora_memory::Kind::Episodic)
        {
            return None;
        }
        if self.normalized == other.normalized {
            return Some("duplicate");
        }
        let conditional = self.conditional || other.conditional;
        let polarity = self.negative != other.negative;
        let mut opposite = false;
        if let (Some(left), Some(right)) = (&self.directive, &other.directive) {
            opposite = left.action != right.action;
            if left.target != right.target {
                let same_topic = self.row.topic.is_some() && self.row.topic == other.row.topic;
                if (opposite || polarity) && left.shorthand(right, same_topic) {
                    return Some(if conditional {
                        "condition_change"
                    } else {
                        "related"
                    });
                }
                return None;
            }
        }
        let shared = self.terms.intersection(&other.terms).count();
        let min = self.terms.len().min(other.terms.len());
        if shared < 2 || shared * 2 < min {
            return None;
        }
        if conditional {
            return (opposite
                || polarity
                || (self.conditional != other.conditional && shared == min))
                .then_some("condition_change");
        }
        if (opposite && !self.negative && !other.negative)
            || (polarity && shared * 3 >= min * 2 && !opposite)
        {
            return Some("possible_conflict");
        }
        None
    }
}

fn revision(a: &Memory, b: &Memory, approvals: &BTreeMap<i64, i64>) -> Result<String> {
    let versions = (approvals.get(&a.id), approvals.get(&b.id));
    Ok(blake3::hash(&serde_json::to_vec(&(a, b, versions))?)
        .to_hex()
        .to_string())
}

/// Never compare raw sources. The recent window is only a discovery heuristic
/// for duplicates and changes of condition, not a cutoff for live conflicts.
pub(crate) fn scan(store: &MemoryStore, now: i64) -> Result<()> {
    compare_visible(store.connection(), store.project(), now, None, None)?;
    Ok(())
}

// Delivery checks live revisions even before the next sweep. Reads must not
// enqueue reviews or write lifecycle data into another worktree.
pub(crate) fn compare_visible(
    db: &rusqlite::Connection,
    project: &str,
    now: i64,
    query: Option<&BTreeSet<i64>>,
    window: Option<&BTreeSet<i64>>,
) -> Result<Vec<(i64, i64)>> {
    let mut conflicts = Vec::new();
    let tx = db.unchecked_transaction()?;
    let scope = memora_memory::repository::comparison_scope(&tx, project)?;
    let claims = tx
        .prepare(&format!("{scope}{READ} WHERE status='active' ORDER BY id"))?
        .query_map(params![project, now], memory)?
        .map(|r| r.map(Claim::new))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let approvals=tx.prepare(&format!("{scope} SELECT a.memory_id,count(*) FROM audit a JOIN scoped m ON m.id=a.memory_id WHERE m.status='active' AND a.action='active' GROUP BY a.memory_id"))?
        .query_map(params![project,now],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<BTreeMap<i64,i64>>>()?;
    let neighbors = if query.is_some() {
        Default::default()
    } else {
        memora_memory::cached_neighbors(
            &tx,
            project,
            &claims.iter().map(|c| &c.row).collect::<Vec<_>>(),
        )?
    };
    // A stream of neutral notes must not evict an opposing rule. During
    // delivery index only ranked hits, but check them against every visible
    // peer, even when the peer did not match the query.
    let mut signals: BTreeMap<(&str, Signal), Vec<usize>> = BTreeMap::new();
    for (pos, claim) in claims.iter().enumerate() {
        if query.is_some_and(|ids| !ids.contains(&claim.row.id)) {
            continue;
        }
        for (signal, _) in claim.signals() {
            for term in &claim.terms {
                signals.entry((term, signal)).or_default().push(pos);
            }
        }
    }
    // Keep explicit topics separate from text terms. An abbreviated exception
    // may share a topic but no literal tokens with the original rule.
    let mut index: BTreeMap<(bool, &str), std::collections::VecDeque<usize>> = BTreeMap::new();
    let mut active = BTreeSet::new();
    let mut existing = tx
        .prepare(
            "SELECT lhs,rhs,revision,id,state,relation FROM memory_comparison WHERE project=?",
        )?
        .query_map([project], |r| {
            Ok((
                (
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ),
                (
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ),
            ))
        })?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    for (pos, b) in claims.iter().enumerate() {
        let mut candidates = BTreeSet::new();
        let in_window = window.is_none_or(|w| w.contains(&b.row.id));
        if query.is_none() {
            let keys = b
                .terms
                .iter()
                .chain(std::iter::once(&b.normalized))
                .map(|k| (false, k))
                .chain(b.row.topic.as_ref().map(|k| (true, k)));
            for (topic, key) in keys {
                let rows = index.entry((topic, key)).or_default();
                if in_window {
                    candidates.extend(rows.iter().copied());
                }
                if rows.len() == 64 {
                    rows.pop_front();
                }
                rows.push_back(pos);
            }
        }
        if !in_window {
            continue;
        }
        let indexed = query.is_none_or(|ids| ids.contains(&b.row.id));
        for (_, opposite) in b.signals() {
            for term in &b.terms {
                if let Some(rows) = signals.get(&(term, opposite)) {
                    // When both endpoints are indexed the higher ID owns the pair.
                    candidates.extend(rows.iter().copied().take_while(|&i| !indexed || i < pos));
                }
            }
        }
        candidates.extend(neighbors.get(&pos).copied());
        for i in candidates {
            if i == pos {
                continue;
            }
            let (a, b) = (&claims[i.min(pos)], &claims[i.max(pos)]);
            let Some(kind) = a
                .compare(b)
                .or_else(|| (neighbors.get(&pos) == Some(&i)).then_some("related"))
            else {
                continue;
            };
            let key = (a.row.id, b.row.id, revision(&a.row, &b.row, &approvals)?);
            if query.is_some() {
                if kind == "possible_conflict"
                    && !existing
                        .get(&key)
                        .is_some_and(|(_, state, _)| state == "dismissed")
                {
                    conflicts.push((a.row.id, b.row.id));
                }
                continue;
            }
            if let Some((id, state, old_kind)) = existing.remove(&key) {
                if state == "resolved" || (state == "pending" && old_kind != kind) {
                    tx.execute(
                        "UPDATE memory_comparison SET state='pending',relation=?,updated_at=? WHERE id=?",
                        params![kind, now, id],
                    )?;
                }
                continue;
            }
            active.insert((key, kind));
        }
    }
    if query.is_some() {
        return Ok(conflicts);
    }
    for ((_, rhs, _), (id, state, _)) in existing {
        if window.is_some_and(|w| !w.contains(&rhs))
            && claims.binary_search_by_key(&rhs, |c| c.row.id).is_ok()
        {
            continue;
        }
        if state == "pending" {
            tx.execute(
                "UPDATE memory_comparison SET state='resolved',updated_at=? WHERE id=?",
                params![now, id],
            )?;
        }
    }
    for ((lhs, rhs, rev), kind) in active {
        tx.execute(
            "INSERT INTO memory_comparison(project,lhs,rhs,revision,relation,state,updated_at)
                    VALUES(?,?,?,?,?,'pending',?)",
            params![project, lhs, rhs, rev, kind, now],
        )?;
    }
    tx.commit()?;
    Ok(conflicts)
}

pub(crate) fn guarded_recall(
    db: &rusqlite::Connection,
    project: &str,
    query: &memora_context::ContextRequest,
    now: i64,
) -> Result<(memora_context::Context, Vec<Memory>)> {
    memora_context::ContextEngine::new(db, project).recall_with_notices(query, now, |ids| {
        let mut notices = Vec::new();
        let excluded = guard(db, project, ids, now, &mut notices)?;
        Ok((excluded, notices))
    })
}

#[cfg(feature = "workbench")]
pub(crate) fn attach_notices(
    context: &mut memora_context::Context,
    notices: &[String],
    budget: usize,
) {
    for notice in notices {
        if context.text.len() + notice.len() < budget {
            context.text.push_str(notice);
            context.text.push('\n');
        }
    }
    context.bytes = context.text.len();
    context.conflicts = notices.to_vec();
}

pub(crate) fn guard(
    db: &rusqlite::Connection,
    project: &str,
    ids: &[i64],
    now: i64,
    notices: &mut Vec<String>,
) -> Result<Vec<i64>> {
    let mut excluded = crate::applicability::stale_ids_at(db, project, ids, now)?;
    let live: BTreeSet<_> = ids
        .iter()
        .copied()
        .filter(|id| !excluded.contains(id))
        .collect();
    if live.is_empty() {
        return Ok(excluded);
    }
    for (a, b) in compare_visible(db, project, now, Some(&live), None)? {
        let mut stale = false;
        for key in [a, b] {
            if !live.contains(&key)
                && crate::applicability::evaluate_for_comparison(db, project, key, now)?
                    .applicability
                    .withheld_from_default_recall()
            {
                stale = true;
                break;
            }
        }
        if stale {
            continue;
        }
        for key in [a, b] {
            if live.contains(&key) && !excluded.contains(&key) {
                excluded.push(key);
            }
        }
        if notices.len() < 4 {
            notices.push(format!("[conflict #{a} / #{b}] Withheld pending review."));
        }
    }
    Ok(excluded)
}

impl MemoraService {
    /// Read-only preflight. A pending proposal cannot create a review,
    /// change the rank of an approved rule, or enter any delivery channel.
    pub fn compare_pending(&self, id: i64, now: i64) -> Result<serde_json::Value> {
        let tx = self.connection().unchecked_transaction()?;
        let candidate = tx.query_row(
            &format!("{SCOPED}{READ} WHERE status='pending' AND id=?3"),
            params![self.project(), now, id],
            memory,
        )?;
        let draft = Claim::new(candidate);
        let mut matches = Vec::new();
        let mut truncated = false;
        {
            let scope = memora_memory::repository::comparison_scope(&tx, self.project())?;
            let mut stmt = tx.prepare(&format!(
                "{scope}{READ} WHERE status='active' ORDER BY id DESC"
            ))?;
            for row in stmt.query_map(params![self.project(), now], memory)? {
                let approved = Claim::new(row?);
                let same_topic = draft.row.topic.is_some() && draft.row.topic == approved.row.topic;
                if let Some(relation) = approved
                    .compare(&draft)
                    .or_else(|| same_topic.then_some("same_topic"))
                {
                    if matches.len() >= 64 {
                        truncated = true;
                        break;
                    }
                    matches
                        .push(serde_json::json!({"approved":approved.row.id,"relation":relation}));
                }
            }
        }
        tx.commit()?;
        Ok(serde_json::json!({"pending":id,"matches":matches,"truncated":truncated}))
    }

    pub fn reconcile(&self, now: i64) -> Result<Vec<Comparison>> {
        scan(self.store(), now)?;
        let mut stmt=self.connection().prepare("SELECT id,lhs,rhs,relation FROM memory_comparison WHERE project=? AND state='pending' ORDER BY id")?;
        Ok(stmt
            .query_map([self.project()], |r| {
                let relation: String = r.get(3)?;
                let suggestion = match relation.as_str() {
                    "related" => "Similar wording or meaning alone is insufficient. Check both claims and their exceptions.",
                    "duplicate" => "Compare support before revoking a redundant copy",
                    "condition_change" => {
                        "Check the conditions and retain every applicable exception"
                    }
                    _ => {
                        "Check the implementation and original sources before revising either rule"
                    }
                };
                Ok(Comparison {
                    id: r.get(0)?,
                    lhs: r.get(1)?,
                    rhs: r.get(2)?,
                    relation,
                    suggestion,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Local review only. Do not send source locations or prior transcripts to MCP.
    pub fn inspect_comparison(&self, id: i64, now: i64) -> Result<serde_json::Value> {
        let pair = self
            .reconcile(now)?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| anyhow::anyhow!("comparison is no longer pending in this project"))?;
        let mut records = vec![];
        for key in [pair.lhs, pair.rhs] {
            // A topic override can hide a published peer from ordinary recall.
            // Recheck its comparison grant without reading private evidence.
            if !self
                .connection()
                .prepare_cached("SELECT 1 FROM memory WHERE id=? AND project=?")?
                .exists(params![key, self.project()])?
            {
                let scope =
                    memora_memory::repository::comparison_scope(self.connection(), self.project())?;
                let mut claim = self.connection().query_row(
                    &format!("{scope}{READ} WHERE id=?3 AND project!=?1 AND status='active'"),
                    params![self.project(), now, key],
                    memory,
                )?;
                claim.replaces = None;
                let applicable = !crate::applicability::evaluate_for_comparison(
                    self.connection(),
                    self.project(),
                    key,
                    now,
                )?
                .applicability
                .withheld_from_default_recall();
                records.push(serde_json::json!({"claim":claim,"scope":"repository",
                    "verification":{"state":if applicable{"repository_approved"}else{"stale"}},
                    "references":[],"observations":[],"commits":[]}));
                continue;
            }
            let e = self.explain(key, now)?;
            ensure!(
                e.memory.state == memora_memory::State::Active,
                "review state changed"
            );
            let verdict = crate::verify::verify_memory(self, key, now)?;
            let mut stmt=self.connection().prepare(
                "SELECT DISTINCT c.commit_sha FROM work_checkpoint_commit c
                 JOIN evidence e ON e.path='checkpoint:'||c.checkpoint_id
                 WHERE e.memory_id=? AND e.agent='distill' AND e.live AND c.project=? ORDER BY c.commit_sha")?;
            let commits = stmt
                .query_map(params![key, self.project()], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            records.push(
                serde_json::json!({"claim":e.memory,"scope":e.scope,"verification":verdict,
                "references":e.evidence,"observations":e.observations,"commits":commits}),
            );
        }
        Ok(serde_json::json!({"comparison":pair,"records":records,"requires_review":true}))
    }

    pub fn dismiss_comparison(&self, id: i64, now: i64) -> Result<()> {
        scan(self.store(), now)?;
        let tx = self.connection().unchecked_transaction()?;
        ensure!(tx.execute("UPDATE memory_comparison SET state='dismissed', updated_at=? WHERE project=? AND id=? AND state='pending'",
            params![now,self.project(),id])?==1,"comparison is not pending in this project");
        tx.execute("INSERT INTO audit(memory_id,at,actor,action) SELECT NULL,?,'local','comparison:dismiss:'||id FROM memory_comparison WHERE id=?",
            params![now,id])?;
        tx.commit()?;
        self.lifecycle_sweep("local", now)?;
        Ok(())
    }
}
