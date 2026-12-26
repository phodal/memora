//! Evaluate working-tree applicability separately from review state.
use crate::MemoraService;
use crate::drift::detect_locus;
use anyhow::Result;
use memora_memory::{Applicability, CheckedLocus, MemoryApplicability, State};
use std::collections::HashMap;

pub fn evaluate(service: &MemoraService, id: i64, now: i64) -> Result<MemoryApplicability> {
    let memory = service.store().explain(id, now)?.memory;
    let review_state = review_state_name(memory.state);
    let loci = service.loci(id)?;
    if loci.is_empty() {
        return Ok(MemoryApplicability::unchecked(id, review_state));
    }
    let mut checked = Vec::new();
    let mut unchecked = Vec::new();
    let mut stale = Vec::new();
    let mut saw_stale = false;
    let mut saw_uncertain = false;
    let mut saw_current = false;
    for locus in loci {
        let hint = detect_locus(service, &locus)?;
        checked.push(CheckedLocus {
            path: hint.path.clone(),
            stable_id: hint.stable_id.clone(),
            symbol_name: hint.symbol_name.clone(),
            kind: hint.kind.clone(),
        });
        match hint.kind.as_str() {
            "current" => saw_current = true,
            "unverifiable" => {
                saw_uncertain = true;
                unchecked.push(format!(
                    "{} could not be verified against the current working tree",
                    locus_label(&locus.path, &locus.symbol_name)
                ));
            }
            other => {
                saw_stale = true;
                stale.push(format!(
                    "{} is {other}",
                    locus_label(&locus.path, &locus.symbol_name)
                ));
            }
        }
    }
    let (applicability, reason) = if saw_stale {
        (
            Applicability::Stale,
            "anchored code evidence no longer matches the current working tree".into(),
        )
    } else if saw_uncertain {
        (
            Applicability::Uncertain,
            "one or more code anchors could not be fully checked".into(),
        )
    } else if saw_current {
        (
            Applicability::Current,
            "checked code anchors match the current working tree".into(),
        )
    } else {
        (
            Applicability::Uncertain,
            "code anchors were present but none could be confirmed current".into(),
        )
    };
    Ok(MemoryApplicability {
        id,
        review_state,
        applicability,
        reason,
        checked,
        unchecked,
        stale,
    })
}

pub fn stale_ids_at(
    db: &rusqlite::Connection,
    project: &str,
    ids: &[i64],
    now: i64,
) -> Result<Vec<i64>> {
    let mut stale = Vec::new();
    for id in ids {
        if evaluate_at(db, project, *id, now)?
            .applicability
            .withheld_from_default_recall()
        {
            stale.push(*id);
        }
    }
    Ok(stale)
}

pub fn evaluate_at(
    db: &rusqlite::Connection,
    project: &str,
    id: i64,
    now: i64,
) -> Result<MemoryApplicability> {
    let scope = memora_memory::repository::recall_scope(db, project)?;
    evaluate_scoped(db, project, id, now, scope)
}

pub(crate) fn evaluate_for_comparison(
    db: &rusqlite::Connection,
    project: &str,
    id: i64,
    now: i64,
) -> Result<MemoryApplicability> {
    let scope = memora_memory::repository::comparison_scope(db, project)?;
    evaluate_scoped(db, project, id, now, scope)
}

fn evaluate_scoped(
    db: &rusqlite::Connection,
    project: &str,
    id: i64,
    now: i64,
    scope: String,
) -> Result<MemoryApplicability> {
    let review_state: String = db.query_row(
        &format!("{scope} SELECT status FROM scoped WHERE id=?3"),
        rusqlite::params![project, now, id],
        |row| row.get(0),
    )?;
    let loci = load_loci(db, id)?;
    if loci.is_empty() {
        return Ok(MemoryApplicability::unchecked(id, review_state));
    }
    let mut checked = Vec::new();
    let mut unchecked = Vec::new();
    let mut stale = Vec::new();
    let mut saw_stale = false;
    let mut saw_uncertain = false;
    let mut saw_current = false;
    for locus in loci {
        let hint = crate::drift::detect_locus_at(db, project, &locus)?;
        checked.push(CheckedLocus {
            path: hint.path.clone(),
            stable_id: hint.stable_id.clone(),
            symbol_name: hint.symbol_name.clone(),
            kind: hint.kind.clone(),
        });
        match hint.kind.as_str() {
            "current" => saw_current = true,
            "unverifiable" => {
                saw_uncertain = true;
                unchecked.push(format!(
                    "{} could not be verified against the current working tree",
                    locus_label(&locus.path, &locus.symbol_name)
                ));
            }
            other => {
                saw_stale = true;
                stale.push(format!(
                    "{} is {other}",
                    locus_label(&locus.path, &locus.symbol_name)
                ));
            }
        }
    }
    let (applicability, reason) = if saw_stale {
        (
            Applicability::Stale,
            "anchored code evidence no longer matches the current working tree".into(),
        )
    } else if saw_uncertain {
        (
            Applicability::Uncertain,
            "one or more code anchors could not be fully checked".into(),
        )
    } else if saw_current {
        (
            Applicability::Current,
            "checked code anchors match the current working tree".into(),
        )
    } else {
        (
            Applicability::Uncertain,
            "code anchors were present but none could be confirmed current".into(),
        )
    };
    Ok(MemoryApplicability {
        id,
        review_state,
        applicability,
        reason,
        checked,
        unchecked,
        stale,
    })
}

fn review_state_name(state: State) -> String {
    serde_json::to_value(state)
        .ok()
        .and_then(|value| value.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| format!("{state:?}").to_ascii_lowercase())
}

fn load_loci(db: &rusqlite::Connection, memory_id: i64) -> Result<Vec<memora_memory::CodeLocus>> {
    let exists: bool = db
        .prepare(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_locus')",
        )?
        .query_row([], |row| row.get(0))?;
    if !exists {
        return Ok(Vec::new());
    }
    let mut stmt = db.prepare(
        "SELECT path,stable_id,symbol_name,body_hash,file_digest,signature
         FROM memory_locus WHERE memory_id=? ORDER BY path,stable_id,symbol_name",
    )?;
    let rows = stmt.query_map([memory_id], |r| {
        Ok(memora_memory::CodeLocus {
            path: r.get(0)?,
            stable_id: r.get(1)?,
            symbol_name: r.get(2)?,
            body_hash: r.get(3)?,
            file_digest: r.get(4)?,
            signature: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn locus_label(path: &str, symbol: &str) -> String {
    if symbol.is_empty() {
        path.to_owned()
    } else {
        format!("{path}#{symbol}")
    }
}

/// Evaluate each id once; callers reuse rows instead of re-running drift checks.
pub fn evaluate_all(
    service: &MemoraService,
    ids: &[i64],
    now: i64,
) -> Result<HashMap<i64, MemoryApplicability>> {
    let mut rows = HashMap::new();
    for id in ids {
        if !rows.contains_key(id) {
            rows.insert(*id, evaluate(service, *id, now)?);
        }
    }
    Ok(rows)
}
