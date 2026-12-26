use anyhow::Result;
use memora::{Center, Review, State};
use serde_json::json;
use std::{fs, path::Path};
fn write(path: &Path, text: &str) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, text)?;
    Ok(())
}
#[test]
fn checkpoint_is_atomic_and_rewrites_invalidate_only_missing_evidence() -> Result<()> {
    let h = tempfile::tempdir()?;
    let home = h.path().canonicalize()?;
    let mut db = Center::open(":memory:", &home)?;
    let file = home.join(".codex/sessions/year/a.jsonl");
    let header = json!({"type":"session_meta","payload":{"cwd":home}});
    let msg = |s: &str| json!({"type":"response_item","payload":{"role":"assistant","type":"message","content":[{"type":"output_text","text":s},{"type":"thinking","text":"excluded"}]}});
    let prefix = format!("{header}\n{}\n", msg("first"));
    write(&file, &format!("{prefix}{}", msg("second")))?;
    let s = db.scan(&home, false, 1)?;
    assert_eq!((s.observations, s.unfinished), (1, 1));
    let id = db.search(Some("first"), None, 5, 1)?[0].id;
    db.review(id, Review::Approve, "owner", 2)?;
    let full = format!("{prefix}{}\n", msg("second"));
    write(&file, &format!("{full}broken\n"))?;
    assert_eq!(db.scan(&home, false, 3)?.errors.len(), 1);
    assert!(db.search(Some("second"), None, 5, 3)?.is_empty());
    write(&file, &full)?;
    let s = db.scan(&home, false, 4)?;
    assert_eq!((s.observations, s.appended), (1, 1));
    assert_eq!(db.scan(&home, false, 4)?.unchanged, 1);
    let other = json!({"type":"turn_context","payload":{"cwd":"/unrelated"}});
    write(
        &file,
        &format!("{header}\n{}\n{other}\n{}\n", msg("third"), msg("excluded")),
    )?;
    assert_eq!(db.scan(&home, false, 5)?.snapshots, 1);
    assert_eq!(db.explain(id, 5)?.memory.state, State::Stale);
    assert!(db.recall("first", 80, 5)?.selected.is_empty());
    assert!(db.search(Some("excluded"), None, 5, 5)?.is_empty());
    fs::remove_file(file)?;
    assert_eq!(db.scan(&home, false, 6)?.withdrawn, 1);
    assert!(db.search(None, Some(State::Pending), 5, 6)?.is_empty());
    Ok(())
}

#[test]
fn mixed_sources_keep_independent_provenance() -> Result<()> {
    let h = tempfile::tempdir()?;
    let home = h.path().canonicalize()?;
    let slug = memora::storage::project_slug(home.to_str().unwrap());
    let mut db = Center::open(":memory:", &home)?;
    let text = "Shared sample";
    let msg = json!({"type":"assistant","cwd":home,"message":{"role":"assistant","content":[{"type":"text","text":text}]}});
    for dir in [
        format!(".claude/projects/{slug}"),
        format!(".qoder/projects/{slug}/transcript"),
    ] {
        write(&home.join(dir).join("one.jsonl"), &format!("{msg}\n"))?;
    }
    let cursor = home.join(format!(
        ".cursor/projects/{}/agent-transcripts/a/a.jsonl",
        slug.trim_start_matches('-')
    ));
    let raw = json!({"role":"user","message":{"content":[{"type":"text","text":text}]}});
    write(&cursor, &format!("{raw}\n"))?;
    let pi = json!({"type":"session","cwd":home});
    let line = json!({"type":"message","message":{"role":"user","content":text}});
    write(
        &home.join(".pi/agent/sessions/p/one.jsonl"),
        &format!("{pi}\n{line}\n"),
    )?;
    let codex = home.join(".codex/archived_sessions/one.jsonl.zst");
    fs::create_dir_all(codex.parent().unwrap())?;
    let header = json!({"type":"session_meta","payload":{"cwd":home}});
    let body =
        json!({"type":"response_item","payload":{"type":"message","role":"user","content":text}});
    fs::write(
        &codex,
        zstd::encode_all(format!("{header}\n{body}\n").as_bytes(), 1)?,
    )?;
    let note = format!(
        "# Task Group: example\napplies_to: cwd={}; reuse_rule=example\n## Reusable knowledge\n- indexed\n# Task Group: other\napplies_to: cwd=/elsewhere;\n## Reusable knowledge\n- excluded\n",
        home.display()
    );
    write(&home.join(".codex/memories/MEMORY.md"), &note)?;
    write(
        &home.join("AGENTS.md"),
        "protect documents\npassword=excluded\n",
    )?;
    let s = db.scan(&home, true, 1)?;
    assert_eq!((s.observations, s.skipped), (7, 1));
    let hits = db.search(Some("Shared"), None, 10, 2)?;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].sources, 5);
    let sessions = db
        .engine()
        .search_sessions(&memora::session::SessionQuery::new("Shared"), 2)?;
    assert_eq!(sessions.total, 5);
    for item in sessions.items {
        let window = db.engine().session_window(item.occurrence, 5, 5)?;
        assert_eq!(window.messages[window.matched].content, text);
    }
    assert!(db.search(Some("excluded"), None, 10, 2)?.is_empty());
    fs::remove_file(cursor)?;
    db.scan(&home, false, 3)?;
    assert_eq!(db.explain(hits[0].id, 3)?.memory.sources, 4);
    Ok(())
}

#[test]
fn sqlite_in_place_edits_refresh_without_changing_the_source() -> Result<()> {
    let h = tempfile::tempdir()?;
    let home = h.path().canonicalize()?;
    let file = home.join(".local/share/opencode/opencode.db");
    fs::create_dir_all(file.parent().unwrap())?;
    let db = rusqlite::Connection::open(&file)?;
    db.execute_batch("CREATE TABLE session(id,directory);CREATE TABLE message(id,session_id,data);CREATE TABLE part(id,message_id,session_id,time_created,data);")?;
    db.execute(
        "INSERT INTO session VALUES ('s',?)",
        [home.to_str().unwrap()],
    )?;
    db.execute(
        "INSERT INTO message VALUES ('m','s',?)",
        [json!({"role":"user"}).to_string()],
    )?;
    db.execute(
        "INSERT INTO part VALUES ('a','m','s',1,?)",
        [json!({"type":"text","text":"before"}).to_string()],
    )?;
    let before = fs::read(&file)?;
    let mut center = Center::open(":memory:", &home)?;
    assert_eq!(center.scan(&home, false, 1)?.observations, 1);
    assert_eq!(before, fs::read(&file)?);
    db.execute(
        "UPDATE part SET data=?",
        [json!({"type":"text","text":"after"}).to_string()],
    )?;
    assert_eq!(center.scan(&home, false, 2)?.observations, 1);
    assert_eq!(
        center.search(Some("before"), None, 10, 2)?[0].state,
        State::Stale
    );
    assert_eq!(
        center.search(Some("after"), None, 10, 2)?[0].state,
        State::Source
    );
    Ok(())
}

#[test]
fn reviewed_summary_requires_all_supporting_observations() -> Result<()> {
    let h = tempfile::tempdir()?;
    let home = h.path().canonicalize()?;
    let mut db = Center::open(":memory:", &home)?;
    write(&home.join("AGENTS.md"), "run check")?;
    write(&home.join("CLAUDE.md"), "use offline")?;
    db.scan(&home, false, 10)?;
    let ids: Vec<_> = db
        .search(None, None, 10, 10)?
        .iter()
        .map(|m| m.id)
        .collect();
    let summary = db.distill(
        "owner",
        ids.clone(),
        "Run check offline".into(),
        memora::Kind::Procedural,
        11,
    )?;
    assert!(db.recall("offline", 200, 11)?.selected.is_empty());
    db.review(summary, Review::Approve, "owner", 12)?;
    assert_eq!(db.recall("offline", 200, 12)?.selected, [summary]);
    assert_eq!(db.explain(summary, 12)?.evidence.len(), 2);
    assert!(
        db.distill(
            "owner",
            vec![summary],
            "recursive".into(),
            memora::Kind::Semantic,
            12
        )
        .is_err()
    );
    fs::remove_file(home.join("AGENTS.md"))?;
    db.scan(&home, false, 13)?;
    assert_eq!(db.explain(summary, 13)?.memory.state, State::Stale);
    assert!(db.recall("offline", 200, 13)?.selected.is_empty());
    Ok(())
}
