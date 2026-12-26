//! V1 stored a digest of the approved summary and its exact evidence.
//! Replay pinned approvals from their original bindings. No text rewrite
//! or classifier may manufacture a new historical decision.
use super::*;

pub(super) fn approved(db: &Connection, row: &rusqlite::Row<'_>) -> Result<Vec<(String, String)>> {
    let mut q = db.prepare_cached(
        "SELECT DISTINCT m.kind,m.content FROM memory_source_ref ref
        JOIN memory m ON ref.memory_id=m.id
        WHERE ref.occurrence=? AND ref.document_id=? AND m.project=? AND m.state='active'",
    )?;
    let rows = q.query_map(
        params![
            row.get::<_, i64>(4)?,
            row.get::<_, i64>(6)?,
            row.get::<_, String>(0)?
        ],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// Old reviews pinned turns, not sentence offsets. Check only the eligible
// sentences in those turns. Refuse ambiguous large replays rather than
// blocking the workbench or trusting a summary without an exact match.
pub(super) fn matches(
    quotes: &BTreeMap<i64, Vec<String>>,
    evidence: &mut [Evidence],
    kind: &str,
    content: &str,
    key: &str,
) -> Result<bool> {
    let mut indices = vec![0; evidence.len()];
    for _ in 0..256 {
        let digest = blake3::hash(&serde_json::to_vec(&(kind, content, &*evidence))?);
        if digest.to_hex().as_str() == key {
            return Ok(true);
        }
        let mut advanced = false;
        for (e, i) in evidence.iter_mut().zip(&mut indices) {
            let options = &quotes[&e.occurrence];
            *i = (*i + 1) % options.len();
            e.quote.clone_from(&options[*i]);
            if *i != 0 {
                advanced = true;
                break;
            }
        }
        if !advanced {
            break;
        }
    }
    Ok(false)
}
