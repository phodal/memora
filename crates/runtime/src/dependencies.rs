//! Explicit, local review of additional anchors. Neither discovery nor ordinary
//! recall writes any binding. CLI and the workbench use the same transaction.
use anyhow::{Result, ensure};
use memora_memory::{CodeLocus, MemoryStore, State};
use rusqlite::params;
use serde::Serialize;
use std::collections::BTreeSet;

mod candidates;

#[derive(Clone, Debug, Serialize)]
pub struct Suggestion {
    pub origin: String,
    pub caller_path: String,
    pub line: usize,
    pub relation: &'static str,
    pub confidence: f64,
    #[serde(flatten)]
    pub locus: CodeLocus,
}

#[derive(Debug, Serialize)]
pub struct Binding {
    pub stable_id: String,
    pub path: String,
    pub symbol_name: String,
    pub origin: String,
    pub relation: String,
    pub actor: String,
    pub revision: String,
    pub confirmed_at: i64,
}

#[derive(Debug, Serialize)]
pub struct Preview {
    pub revision: String,
    pub entries: Vec<CodeLocus>,
    pub suggestions: Vec<Suggestion>,
    pub confirmed: Vec<Binding>,
    pub gaps: BTreeSet<&'static str>,
}

fn preview(store: &MemoryStore, id: i64, now: i64) -> Result<Preview> {
    let memory = store.owned_memory(id, now)?;
    ensure!(
        matches!(memory.state, State::Active | State::Pending),
        "memory must be active or pending in this project"
    );
    let db = store.connection();
    let mut stmt = db.prepare(
        "SELECT stable_id,path,symbol_name,origin,relation,actor,revision,confirmed_at
        FROM memory_dependency WHERE memory_id=? ORDER BY stable_id",
    )?;
    let confirmed = stmt
        .query_map([id], |r| {
            Ok(Binding {
                stable_id: r.get(0)?,
                path: r.get(1)?,
                symbol_name: r.get(2)?,
                origin: r.get(3)?,
                relation: r.get(4)?,
                actor: r.get(5)?,
                revision: r.get(6)?,
                confirmed_at: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let all = store.loci(id)?;
    let mut p = Preview {
        revision: String::new(),
        entries: all
            .iter()
            .filter(|e| {
                !confirmed.iter().any(|b| {
                    b.stable_id == e.stable_id && b.path == e.path && b.symbol_name == e.symbol_name
                })
            })
            .cloned()
            .collect(),
        confirmed,
        suggestions: vec![],
        gaps: BTreeSet::new(),
    };
    let mut stamp = blake3::Hasher::new();
    // Include the review sequence even if a revoke/reopen/approve cycle
    // produced the same state and timestamp.
    let seq: i64 = db.query_row(
        "SELECT coalesce(max(rowid),0) FROM audit WHERE memory_id=?",
        [id],
        |r| r.get(0),
    )?;
    stamp.update(&serde_json::to_vec(&(store.project(), &memory, seq, &all))?);
    if p.entries.is_empty() {
        p.gaps.insert("no_manual_anchor");
    } else if std::env::var("MEMORA_DEPENDENCY_SUGGESTIONS").as_deref() == Ok("0") {
        p.gaps.insert("suggestions_disabled");
    } else if !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_call')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        p.gaps.insert("run_code_index");
    } else {
        candidates::discover(store, &memory.content, &all, &mut p, &mut stamp)?;
    }
    stamp.update(&serde_json::to_vec(&p)?);
    p.revision = stamp.finalize().to_hex().to_string();
    Ok(p)
}

/// Stable IDs are accepted only from a fresh preview in the owning project.
/// A preview digest is an optimistic concurrency check, never a privilege.
pub fn review(
    store: &MemoryStore,
    id: i64,
    now: i64,
    confirm: Option<&str>,
    select: &[String],
    remove: &[String],
) -> Result<Preview> {
    if confirm.is_none() {
        ensure!(
            select.is_empty() && remove.is_empty(),
            "preview revision required"
        );
        return preview(store, id, now);
    }
    ensure!(
        !select.is_empty() || !remove.is_empty(),
        "select at least one change"
    );
    let db = store.connection();
    let tx = db.unchecked_transaction()?;
    let p = preview(store, id, now)?;
    ensure!(
        confirm == Some(p.revision.as_str()),
        "review changed; refresh dependencies"
    );
    let mut seen = BTreeSet::new();
    for key in select {
        ensure!(seen.insert(key), "duplicate dependency");
        let s = p
            .suggestions
            .iter()
            .find(|s| &s.locus.stable_id == key)
            .ok_or_else(|| anyhow::anyhow!("unknown dependency; refresh preview"))?;
        store.bind_locus(id, &s.locus)?;
        tx.execute("INSERT INTO memory_dependency(memory_id,path,stable_id,symbol_name,origin,relation,actor,revision,confirmed_at)
            VALUES(?,?,?,?,?,?,'local',?,?)",
            params![id,s.locus.path,key,s.locus.symbol_name,s.origin,s.relation,p.revision,now])?;
        tx.execute(
            "INSERT INTO audit VALUES(?,?,'local',?)",
            params![id, now, format!("confirm_dependency {key}")],
        )?;
    }
    for key in remove {
        ensure!(seen.insert(key), "duplicate dependency");
        let b = p
            .confirmed
            .iter()
            .find(|b| &b.stable_id == key)
            .ok_or_else(|| anyhow::anyhow!("unknown confirmed dependency"))?;
        ensure!(tx.execute("DELETE FROM memory_locus WHERE memory_id=? AND path=? AND stable_id=? AND symbol_name=?",
            params![id,b.path,key,b.symbol_name])?==1,"missing dependency");
        tx.execute(
            "INSERT INTO audit VALUES(?,?,'local',?)",
            params![id, now, format!("remove_dependency {key}")],
        )?;
    }
    let result = preview(store, id, now)?;
    tx.commit()?;
    Ok(result)
}
