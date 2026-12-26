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

pub(super) fn include_suspended(db: &Connection, items: &mut Vec<Pattern>) -> Result<()> {
    let mut q = db.prepare(
        "SELECT DISTINCT p.fingerprint FROM pattern_review p
      JOIN shared_grant g ON g.review=p.id
      WHERE instr(p.fingerprint,':')=0 AND p.state='active' AND g.revoked IS NULL
      AND p.id=(SELECT max(id) FROM pattern_review WHERE fingerprint=p.fingerprint)",
    )?;
    for key in q.query_map([], |r| r.get::<_, String>(0))? {
        let key = key?;
        if !items.iter().any(|i| i.key == key) {
            items.push(Pattern {
                key,
                semantic: false,
                group: None,
                kind: "procedural".into(),
                content: "旧版证据无法核对，授权已暂停".into(),
                evidence: vec![],
                state: "suspended",
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_requires_the_bound_summary_and_exact_eligible_quote() {
        let mut evidence = [Evidence {
            project: "a".into(),
            repository: "a".into(),
            workspace: 1,
            agent: "test".into(),
            path: "turn".into(),
            position: "1".into(),
            occurrence: 1,
            quote: "second".into(),
            document: 2,
            memory: None,
            version: None,
            session: String::new(),
            kind: String::new(),
        }];
        let digest =
            blake3::hash(&serde_json::to_vec(&("rule", "approved", &evidence)).unwrap()).to_hex();
        let quotes = BTreeMap::from([(1, vec!["first".into(), "second".into()])]);
        evidence[0].quote = "first".into();
        assert!(matches(&quotes, &mut evidence, "rule", "approved", &digest).unwrap());
        assert_eq!(evidence[0].quote, "second");
        evidence[0].quote = "first".into();
        assert!(!matches(&quotes, &mut evidence, "rule", "changed", &digest).unwrap());
        assert!(
            !matches(
                &BTreeMap::from([(1, vec!["first".into()])]),
                &mut evidence,
                "rule",
                "approved",
                &digest
            )
            .unwrap()
        );
    }
}
