use anyhow::Result;
use memora::{Center, ContextRequest, Review, session::SessionQuery};
use serde_json::json;
use std::fs;

#[test]
fn task_anchors_are_exact_and_trial_cannot_change_the_real_context() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let project = tmp.path();
    fs::write(
        project.join("AGENTS.md"),
        "src/mcp.rs validates Recall before use\nsrc/web.rs validates RecallPreview\nsrc/mcp.rs pending suggestion\n",
    )?;
    let mut center = Center::open(":memory:", project)?;
    center.scan(project, false, 1)?;
    let id = |q: &str| center.search(Some(q), None, 1, 1).unwrap()[0].id;
    let first = id("before");
    let second = id("RecallPreview");
    let pending = id("suggestion");
    center.propose_source(pending, "test", 1)?;
    for key in [first, second] {
        center.review(key, Review::Approve, "test", 2)?;
    }
    assert!(
        center
            .recall("修改逻辑 src/other.rs", 4096, 3)?
            .selected
            .is_empty()
    );
    let mut q = ContextRequest::new("修改逻辑", 4096);
    q.files = vec!["src/other.rs".into()];
    assert!(center.context(&q, 3)?.selected.is_empty());
    q.symbols = vec!["Recall".into()];
    assert_eq!(center.context(&q, 3)?.selected, [first]);
    q.symbols.clear();
    q.files = vec!["src/mcp.rs".into()];
    let lab = center.engine().simulate(&q, &[pending], 3)?;
    assert_eq!(lab.actual.context.selected, [first]);
    assert_eq!(lab.actual.candidates.len(), 1);
    assert!(lab.actual.candidates[0].signals.file);
    assert!(lab.preview.selected.contains(&pending));
    assert_eq!(center.context(&q, 3)?.text, lab.actual.context.text);
    q.task = "validates".into();
    q.limit = Some(1);
    let trace = center.engine().inspect(&q, 3)?;
    assert_eq!(trace.context.selected, [first]);
    assert!(trace.candidates[0].signals.lexical_rank.is_some());
    q.budget = 1;
    assert_eq!(center.context(&q, 3)?.over_budget.len(), 2);
    center.review(first, Review::Revoke, "test", 4)?;
    assert_eq!(center.context(&q, 4)?.over_budget, [second]);
    Ok(())
}

#[test]
fn session_occurrences_are_ordered_scoped_and_withdrawable() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let dir = home.join(".codex/sessions");
    fs::create_dir_all(&dir)?;
    let other = home.join("other");
    fs::create_dir(&other)?;
    let mut center = Center::open(home.join("db"), &home)?;
    let mut sibling = Center::open(home.join("db"), &other)?;
    let header = json!({"type":"session_meta","payload":{"cwd":home}});
    let switch = json!({"type":"turn_context","payload":{"cwd":other}});
    let msg = |role: &str, text: &str| json!({"type":"response_item","payload":{"role":role,"type":"message","content":text}});
    let mut log = format!("{header}\n");
    for (i, text) in [
        "first",
        "需要审批",
        "third",
        "fourth",
        "fifth",
        "sixth",
        "seventh",
        "保留人工审批",
        "final",
    ]
    .iter()
    .enumerate()
    {
        log.push_str(&format!(
            "{}\n",
            msg(if i % 2 == 0 { "assistant" } else { "user" }, text)
        ));
    }
    log.push_str(&format!("{switch}\n{}\n", msg("user", "foreign-only")));
    fs::write(dir.join("one.jsonl"), &log)?;
    fs::write(
        dir.join("two.jsonl"),
        format!(
            "{header}\n{}\n{}\n",
            msg("user", "需要审批"),
            msg("assistant", "different")
        ),
    )?;
    fs::write(home.join("AGENTS.md"), "需要审批")?;
    center.scan(&home, false, 1)?;
    sibling.scan(&home, false, 1)?;
    let q = SessionQuery::new("需要审批");
    let page = center.engine().search_sessions(&q, 2)?;
    assert_eq!(page.total, 2);
    let mut paged = SessionQuery::new("需要审批");
    paged.limit = 1;
    paged.offset = 1;
    assert_eq!(
        center.engine().search_sessions(&paged, 2)?.items[0].occurrence,
        page.items[1].occurrence
    );
    paged.offset = 2;
    let empty = center.engine().search_sessions(&paged, 2)?;
    assert_eq!(empty.total, 2);
    assert!(empty.items.is_empty());
    paged.offset = 0;
    paged.agent = Some("claude");
    assert_eq!(center.engine().search_sessions(&paged, 2)?.total, 0);
    assert_eq!(page.items[0].id, page.items[1].id);
    assert_ne!(page.items[0].occurrence, page.items[1].occurrence);
    let key = page
        .items
        .iter()
        .find(|m| m.session == "one.jsonl")
        .unwrap()
        .occurrence;
    let w = center.engine().session_window(key, 1, 1)?;
    assert_eq!((w.total, w.matched), (9, 1));
    assert_eq!(
        w.messages
            .iter()
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>(),
        ["first", "需要审批", "third"]
    );
    assert_eq!(w.closing[0].content, "保留人工审批");
    assert_eq!(w.closing[1].content, "final");
    let last = center
        .engine()
        .session_window(w.closing[1].occurrence, 0, 0)?;
    assert_eq!(last.messages.len(), 1);
    assert!(last.closing.is_empty());
    assert!(sibling.engine().session_window(key, 4, 4).is_err());
    assert!(center.engine().session_window(key, usize::MAX, 4).is_err());
    assert!(center.recall("审批", 4096, 2)?.selected.is_empty());
    assert_eq!(
        center
            .engine()
            .search_sessions(&SessionQuery::new(""), 2)?
            .total,
        11
    );
    fs::remove_file(dir.join("one.jsonl"))?;
    center.scan(&home, false, 3)?;
    assert!(center.engine().session_window(key, 1, 1).is_err());
    assert_eq!(center.engine().search_sessions(&q, 3)?.total, 1);
    Ok(())
}

#[test]
fn opencode_shared_database_keeps_conversations_separate() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let path = home.join(".local/share/opencode/opencode.db");
    fs::create_dir_all(path.parent().unwrap())?;
    let db = rusqlite::Connection::open(path)?;
    db.execute_batch("CREATE TABLE session(id,directory);CREATE TABLE message(id,session_id,data);CREATE TABLE part(id,message_id,session_id,time_created,data);")?;
    for id in ["s", "s2"] {
        db.execute(
            "INSERT INTO session VALUES (?1,?2)",
            rusqlite::params![id, home.to_str()],
        )?;
        db.execute(
            "INSERT INTO message VALUES (?1,?1,?2)",
            [id, r#"{"role":"user"}"#],
        )?;
    }
    for (part, id, time, content) in [
        ("a", "s", 20, "last"),
        ("b", "s2", 15, "unrelated"),
        ("z", "s", 10, "first"),
    ] {
        db.execute(
            "INSERT INTO part VALUES (?1,?2,?2,?3,?4)",
            rusqlite::params![
                part,
                id,
                time,
                json!({"type":"text","text":content}).to_string()
            ],
        )?;
    }
    let mut center = Center::open(":memory:", &home)?;
    center.scan(&home, false, 1)?;
    let page = center
        .engine()
        .search_sessions(&SessionQuery::new("last"), 1)?;
    let w = center
        .engine()
        .session_window(page.items[0].occurrence, 3, 3)?;
    assert_eq!(w.session, "s");
    assert_eq!(w.total, 2);
    assert_eq!(w.messages[0].content, "first");
    assert_eq!(w.matched, 1);
    Ok(())
}

#[test]
fn long_approved_memory_recall_uses_source_ranges_within_budget() -> Result<()> {
    use memora::{Kind, Proposal};
    let tmp = tempfile::tempdir()?;
    let mut center = Center::open(":memory:", tmp.path())?;
    let content = format!(
        "Release notes\n{}\nThe deployment uses the violet gateway with a fixed retry threshold.\n{}",
        "Routine archival message. ".repeat(180),
        "Routine details. ".repeat(60)
    );
    let id = center.propose(
        "test",
        Proposal {
            kind: Kind::Episodic,
            content: content.clone(),
            topic: None,
            replaces: None,
            valid_until: None,
        },
        1,
    )?;
    center.review(id, Review::Approve, "test", 2)?;
    let pending = center.propose(
        "test",
        Proposal {
            kind: Kind::Episodic,
            content: format!(
                "{}\nThe violet gateway proposal changes the retry threshold.",
                "Unverified draft. ".repeat(180)
            ),
            topic: None,
            replaces: None,
            valid_until: None,
        },
        2,
    )?;
    let request = ContextRequest::new("violet gateway fixed retry threshold", 700);
    let actual = center.engine().recall(&request, 3)?;
    assert_eq!(actual.selected, [id]);
    assert!(actual.text.contains("violet gateway"), "{}", actual.text);
    assert!(actual.bytes <= 700 && actual.text.len() == actual.bytes);
    let excerpt = actual
        .excerpts
        .iter()
        .find(|excerpt| excerpt.id == id)
        .unwrap();
    assert!(
        excerpt
            .passages
            .iter()
            .all(|span| content.get(span.start..span.end).is_some())
    );
    assert!(excerpt.passages.iter().any(|span| span.start > 1600));
    assert!(
        actual
            .memory_content(id, &content)
            .unwrap()
            .contains("violet gateway")
    );
    assert!(actual.memory_content(pending, "pending").is_none());
    let mut pack_request = memora::PackRequest::new("violet gateway fixed retry threshold");
    pack_request.include_code = false;
    pack_request.include_domain = false;
    pack_request.budget = Some(8192);
    let pack = center.service().context_pack(&pack_request, 3)?;
    let memory = pack
        .memory_context
        .iter()
        .find(|memory| memory.id == id)
        .expect("approved passage in context pack");
    assert!(memory.content.contains("violet gateway") && memory.content.len() < content.len());
    assert!(!memory.passages.is_empty());

    let trial = center.engine().simulate(&request, &[pending], 3)?;
    assert_eq!(trial.actual.context.text, actual.text);
    center.review(id, Review::Revoke, "test", 4)?;
    assert!(center.engine().recall(&request, 4)?.selected.is_empty());
    Ok(())
}

#[test]
fn passage_selection_preserves_exact_hints_with_a_tight_budget() -> Result<()> {
    use memora::{Kind, Proposal};
    let tmp = tempfile::tempdir()?;
    let mut center = Center::open(":memory:", tmp.path())?;
    let id = center.propose(
        "test",
        Proposal {
            kind: Kind::Episodic,
            content: format!(
                "{}\nOnly src/mcp.rs contains start_server.\n{}",
                "src mcp rs start server archive. ".repeat(170),
                "archive ".repeat(140)
            ),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        1,
    )?;
    center.review(id, Review::Approve, "owner", 2)?;
    let mut request = ContextRequest::new("archive", 700);
    request.files.push("src/mcp.rs".into());
    request.symbols.push("start_server".into());
    let result = center.engine().recall(&request, 3)?;
    assert!(
        result.text.contains("src/mcp.rs contains start_server"),
        "{}",
        result.text
    );
    assert!(result.bytes <= 700);
    Ok(())
}
