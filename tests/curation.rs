use anyhow::Result;
use memora::{ContextRequest, Kind, MemoraService, Proposal, Review, State};
use rusqlite::params;

fn proposal(s: &mut MemoraService, actor: &str, text: &str, title: &str) -> Result<i64> {
    let id = s.propose(
        actor,
        Proposal {
            content: text.into(),
            kind: Kind::Constraint,
            topic: None,
            replaces: None,
            valid_until: None,
        },
        1,
    )?;
    if actor == "model" {
        s.connection().execute(
            "INSERT INTO brief_item(id,title,rank) VALUES(?,?,1)",
            params![id, title],
        )?;
    }
    s.review(id, Review::Approve, "local", 2)?;
    Ok(id)
}

#[test]
fn preview_reset_and_refresh_preserve_pins_manual_rules_and_sources() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut s = MemoraService::open(":memory:", dir.path())?;
    let hand = proposal(&mut s, "local", "release preserve manual", "")?;
    let pinned = proposal(&mut s, "model", "release pinned exception", "release")?;
    s.connection()
        .execute("INSERT INTO personal_pin VALUES(?)", [pinned])?;
    let high = proposal(&mut s, "model", "release prefer quality", "release")?;
    s.connection().execute(
        "INSERT INTO recall_hint(memory_id,feedback) VALUES(?,1)",
        [high],
    )?;
    let low = proposal(&mut s, "model", "release recent item", "release")?;
    let exception = proposal(&mut s, "model", "release only if cancelled", "release")?;
    let q = ContextRequest::new("release", 4096);
    let recall = |s: &MemoraService| -> Result<Vec<i64>> {
        let mut ids = s.recall(&q, 10)?.selected;
        ids.sort_unstable();
        Ok(ids)
    };
    let all = vec![hand, pinned, high, low, exception];
    assert_eq!(recall(&s)?, all);
    let preview = s.curate(Some(3), Some(1), false, 4)?;
    assert_eq!(preview.selected, 2);
    assert_eq!(recall(&s)?, all);
    s.curate(Some(3), Some(1), true, 5)?;
    assert_eq!(recall(&s)?, vec![hand, pinned, high, exception]);
    assert_eq!(s.explain(low, 6)?.memory.state, State::Active);
    assert!(!s.explain(low, 6)?.evidence.is_empty());
    s.curate(Some(1), None, true, 7)?;
    assert_eq!(recall(&s)?, vec![hand, pinned, exception]);
    s.review(exception, Review::Revoke, "local", 8)?;
    assert_eq!(recall(&s)?, vec![hand, pinned]);
    s.refresh_curation(9)?;
    assert_eq!(recall(&s)?, vec![hand, pinned, high]);
    s.reset_curation()?;
    assert_eq!(recall(&s)?, vec![hand, pinned, high, low]);
    assert!(s.refresh_curation(11)?.is_none());
    Ok(())
}
