use anyhow::Result;
use memora_code::CodeIndex;
use rusqlite::Connection;
use std::{fs, process::Command};

fn git(root: &std::path::Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(root)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn commit(root: &std::path::Path) {
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.org",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "start",
        ],
    );
}

fn hits(index: &CodeIndex<'_>, query: &str) -> Result<Vec<(String, String, usize)>> {
    Ok(index
        .search(query, 12, false, &[])?
        .hits
        .into_iter()
        .map(|h| (h.location.path, h.location.name, h.location.start))
        .collect())
}

#[test]
fn scoped_lookup_keeps_worktrees_isolated_across_lifecycle_changes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let root = home.join("main");
    let linked = home.join("linked");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("a.rs"),
        "fn sharedIdentifier() { let payload = \"rareNeedleTerm\"; }\nfn keepLocal() {}\n",
    )?;
    fs::write(
        root.join("b.rs"),
        "fn onlyMain() { let x = \"mainOnlyTerm\"; }\n",
    )?;
    commit(&root);
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );

    let db_path = home.join("index.sqlite");
    let db = Connection::open(&db_path)?;
    let main = CodeIndex::new(&db, root.to_str().unwrap());
    let sibling = CodeIndex::new(&db, linked.to_str().unwrap());
    main.refresh()?;
    sibling.refresh()?;

    let mut plan = db.prepare(
        "EXPLAIN QUERY PLAN SELECT s.id FROM code_terms CROSS JOIN code_symbol s
         ON s.project=? AND coalesce(s.fts,s.id)=+code_terms.rowid
         WHERE code_terms MATCH ?",
    )?;
    let details = plan
        .query_map(
            rusqlite::params![linked.to_str().unwrap(), "\"rareneedleterm\""],
            |r| r.get::<_, String>(3),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert!(
        details.iter().any(|d| d.contains("code_definition_scope")),
        "{details:?}"
    );

    assert_eq!(
        hits(&sibling, "rareNeedleTerm")?[0],
        ("a.rs".into(), "sharedIdentifier".into(), 1)
    );
    assert_eq!(hits(&main, "rareNeedleTerm")?[0].1, "sharedIdentifier");

    fs::write(
        root.join("a.rs"),
        "fn editedMain() { let payload = \"editedNeedleTerm\"; }\n",
    )?;
    main.refresh()?;
    assert!(
        hits(&main, "\"rareNeedleTerm\"")?
            .iter()
            .all(|hit| hit.1 != "sharedIdentifier")
    );
    assert_eq!(hits(&sibling, "rareNeedleTerm")?[0].1, "sharedIdentifier");
    assert_eq!(hits(&main, "editedNeedleTerm")?[0].1, "editedMain");
    assert!(
        hits(&sibling, "\"editedNeedleTerm\"")?
            .iter()
            .all(|hit| hit.1 != "editedMain")
    );

    // The compact function query must apply the checkout mapping even
    // when the same relative path has different contents in each project.
    let query = "locate rare needle term payload";
    let page = sibling.context(query)?;
    assert!(
        page.targets
            .iter()
            .any(|e| e.snippet.contains("rareNeedleTerm"))
    );
    assert!(
        !page
            .targets
            .iter()
            .any(|e| e.snippet.contains("editedNeedleTerm"))
    );
    assert!(
        !main
            .context(query)?
            .targets
            .iter()
            .any(|e| e.snippet.contains("rareNeedleTerm"))
    );
    fs::rename(linked.join("a.rs"), linked.join("renamed.rs"))?;
    git(&linked, &["add", "-A"]);
    sibling.refresh()?;
    assert_eq!(hits(&sibling, "rareNeedleTerm")?[0].0, "renamed.rs");
    assert!(
        hits(&main, "\"rareNeedleTerm\"")?
            .iter()
            .all(|hit| hit.1 != "sharedIdentifier")
    );

    fs::write(linked.join(".gitignore"), "renamed.rs\n")?;
    assert!(
        !sibling
            .context(query)?
            .targets
            .iter()
            .any(|e| e.path == "renamed.rs")
    );
    sibling.refresh()?;
    assert!(
        hits(&sibling, "\"rareNeedleTerm\"")?
            .iter()
            .all(|hit| hit.0 != "renamed.rs")
    );
    fs::remove_file(linked.join(".gitignore"))?;
    sibling.refresh()?;
    assert_eq!(hits(&sibling, "rareNeedleTerm")?[0].0, "renamed.rs");

    db.execute(
        "DELETE FROM code_file WHERE project=?",
        [root.to_str().unwrap()],
    )?;
    sibling.refresh()?;
    assert_eq!(hits(&sibling, "rareNeedleTerm")?[0].1, "sharedIdentifier");
    let foreign: i64 = db.query_row(
        "SELECT count(*) FROM code_symbol WHERE project=? AND fts IS NOT NULL",
        [linked.to_str().unwrap()],
        |r| r.get(0),
    )?;
    assert!(
        foreign > 0,
        "remaining tree must keep shared document pointers"
    );

    assert!(
        sibling
            .context(query)?
            .targets
            .iter()
            .any(|e| e.path == "renamed.rs")
    );
    fs::remove_file(linked.join("renamed.rs"))?;
    git(&linked, &["add", "-A"]);
    assert!(
        !sibling
            .context(query)?
            .targets
            .iter()
            .any(|e| e.path == "renamed.rs")
    );
    sibling.refresh()?;
    assert!(
        hits(&sibling, "\"rareNeedleTerm\"")?
            .iter()
            .all(|hit| hit.1 != "sharedIdentifier")
    );
    let leftover: i64 = db.query_row(
        "SELECT count(*) FROM code_terms WHERE code_terms MATCH 'rareneedleterm'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(leftover, 0);
    Ok(())
}

#[test]
fn upgraded_legacy_index_stays_searchable_after_project_backfill() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("a.rs"),
        "fn legacyNeedle() { let x = \"legacyBodyTerm\"; }",
    )?;
    git(&root, &["add", "a.rs"]);
    let db = Connection::open_in_memory()?;
    db.execute_batch(include_str!("../src/schema.sql"))?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    db.execute_batch(
        "DROP INDEX IF EXISTS code_definition_scope;
         DROP INDEX IF EXISTS code_passage_scope;",
    )?;
    assert_eq!(hits(&index, "legacyNeedle")?[0].1, "legacyNeedle");
    index.refresh()?;
    let scoped: i64 = db.query_row(
        "SELECT count(*) FROM sqlite_master WHERE name='code_definition_scope'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(scoped, 1);
    assert_eq!(hits(&index, "legacyBodyTerm")?[0].1, "legacyNeedle");
    Ok(())
}

#[test]
fn independent_rebuild_matches_linked_search_order() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let root = home.join("main");
    let linked = home.join("linked");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q"]);
    for i in 0..24 {
        fs::write(
            root.join(format!("f{i}.rs")),
            format!("fn item{i}() {{ let s = \"sharedToken{i}\"; }}\n"),
        )?;
    }
    commit(&root);
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
            "HEAD",
        ],
    );
    let shared = Connection::open_in_memory()?;
    let a = CodeIndex::new(&shared, root.to_str().unwrap());
    let b = CodeIndex::new(&shared, linked.to_str().unwrap());
    a.refresh()?;
    b.refresh()?;
    let independent = Connection::open_in_memory()?;
    let rebuilt = CodeIndex::new(&independent, linked.to_str().unwrap());
    rebuilt.refresh()?;
    for q in ["item3", "sharedToken7", "item1 OR item2"] {
        assert_eq!(hits(&b, q)?, hits(&rebuilt, q)?, "{q}");
        assert_eq!(hits(&a, q)?, hits(&b, q)?, "{q}");
    }
    Ok(())
}

#[test]
fn qualified_method_with_trailing_prose_keeps_its_definition() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("lib.rs"),
        "struct Patch;\nimpl Patch {\n    fn apply(&self) -> bool { false }\n}\n",
    )?;
    fs::write(
        root.join("other.rs"),
        "struct Document;\nimpl Document {\n    fn apply(&self) { document_length(); }\n}\n",
    )?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    for query in [
        "Patch::apply document length",
        "Patch::apply 文档长度",
        "Patch.apply document length",
        "Patch.apply() 文档长度",
        "Patch::apply()",
    ] {
        let result = index.search(query, 1, false, &[])?;
        assert_eq!(result.hits[0].location.name, "Patch::apply");
        assert!(result.hits[0].snippet.contains("false"));
    }
    let mut pair = index.search("Patch.apply Document::apply", 2, false, &[])?;
    assert!(
        pair.defer_secondary_matches("Patch.apply Document::apply")
            .is_empty()
    );
    assert_eq!(pair.hits.len(), 2);
    for name in ["Patch::apply", "Document::apply"] {
        assert!(pair.hits.iter().any(|h| h.location.name == name));
    }
    let mut single = index.search("Patch.apply", 8, false, &[])?;
    let deferred = single.defer_secondary_matches("Patch.apply");
    assert!(deferred.iter().any(|h| h.name == "Document::apply"));
    assert_eq!(single.hits[0].location.name, "Patch::apply");
    Ok(())
}

#[test]
fn same_symbol_prefers_source_unless_a_bundle_is_named() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for dir in ["dist", "lib"] {
        fs::create_dir(root.join(dir))?;
        fs::write(
            root.join(dir).join("fold.js"),
            "export function foldHeader(value) { return value.trim(); }\n",
        )?;
    }
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let paths = hits(&index, "where is foldHeader implemented")?;
    assert_eq!(paths[0].0, "lib/fold.js");
    assert!(paths.iter().any(|h| h.0 == "dist/fold.js"));
    assert_eq!(
        hits(&index, "foldHeader in dist/fold.js")?[0].0,
        "dist/fold.js"
    );
    Ok(())
}

#[test]
fn prose_can_reach_past_repeated_definitions_without_bypassing_freshness() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let src = (0..12)
        .map(|i| format!("fn fold_header_{i}() {{}}\n"))
        .collect::<String>();
    fs::write(root.join("a.rs"), &src)?;
    fs::write(root.join("b.rs"), "fn fold_header_more() {}\n")?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let query = "fold header";
    let h = hits(&index, query)?;
    assert_eq!(h.len(), 12);
    assert_ne!(h[0].0, h[1].0);
    fs::write(root.join("b.rs"), "fn gone() {}\n")?;
    let h = hits(&index, query)?;
    assert_eq!(h.len(), 12);
    assert!(h.iter().all(|x| x.0 == "a.rs"));
    Ok(())
}

#[test]
fn report_retrieves_late_diagnostic_and_named_module_past_the_token_budget() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("delivery.rs"), "fn acknowledge() {}\n")?;
    fs::write(root.join("queue.rs"), "fn recover_offset() {}\n")?;
    fs::write(root.join("debug.rs"), "fn record_status() {}\n")?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let query = format!(
        "Delivery stalls while draining\n{}\nReadError: recover offset",
        "record status ".repeat(100)
    );
    let h = hits(&index, &query)?;
    assert!(h.iter().any(|h| h.0 == "delivery.rs"));
    assert!(h.iter().any(|h| h.0 == "queue.rs"));
    assert!(h.iter().any(|h| h.0 == "debug.rs"));
    Ok(())
}

#[test]
fn paths_inside_a_patch_do_not_monopolize_the_report() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let src = (0..60)
        .map(|i| format!("fn dispatch_event_{i}() {{}}\n"))
        .collect::<String>();
    fs::write(root.join("example.rs"), src)?;
    fs::write(root.join("handlers.rs"), "fn dispatch_event() {}\n")?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let report = format!(
        "Handlers fail to dispatch an event\n{}\n--- example.rs\n+++ example.rs",
        "dispatch event ".repeat(44)
    );
    let h = hits(&index, &report)?;
    assert!(h.iter().take(5).any(|h| h.0 == "handlers.rs"));
    assert!(h.iter().take(5).any(|h| h.0 == "example.rs"));
    let explicit = format!("Find dispatch in example.rs\n{report}");
    assert_eq!(hits(&index, &explicit)?[0].0, "example.rs");
    Ok(())
}

#[test]
fn declaration_pair_is_local_unambiguous_and_fresh() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir(root.join("ui"))?;
    fs::write(
        root.join("ui/Panel.jsx"),
        "export function Panel() { return 'collapse drawer'; }",
    )?;
    let decl = root.join("ui/Panel.d.ts");
    let types = "export interface PanelProps { tint: string; }";
    fs::write(&decl, types)?;
    fs::write(
        root.join("Panel.d.ts"),
        "export interface PanelProps { width: number; }",
    )?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let h = hits(&index, "collapse drawer")?;
    assert_eq!(h[0].0, "ui/Panel.jsx");
    assert_eq!(h[1].0, "ui/Panel.d.ts");
    assert_eq!(h[1].1, "PanelProps");
    let reverse = hits(&index, "PanelProps tint")?;
    assert_eq!(reverse[0].0, "ui/Panel.d.ts");
    assert_eq!(reverse[1].0, "ui/Panel.jsx");
    fs::write(&decl, "export interface Gone {}")?;
    assert!(
        !hits(&index, "collapse drawer")?
            .iter()
            .any(|h| h.0.ends_with(".d.ts"))
    );
    fs::write(&decl, types)?;
    fs::write(root.join("ui/Panel.tsx"), "export function alternate() {}")?;
    commit(&root);
    index.refresh()?;
    assert!(
        !hits(&index, "collapse drawer")?
            .iter()
            .any(|h| h.0.ends_with(".d.ts"))
    );
    Ok(())
}

#[test]
fn issue_evidence_respects_explicit_paths_exact_names_and_live_visibility() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("settings.py"), "MAX_RETRIES = 4\n")?;
    fs::write(
        root.join("client.py"),
        "def retries(): return MAX_RETRIES\n",
    )?;
    fs::write(root.join("queue.py"), "class RetryQueue: pass\n")?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;

    let default = "Change the default MAX_RETRIES";
    let issue = "Fix `RetryQueue` failures\nRetry count differs from the client";
    assert_eq!(hits(&index, default)?[0].0, "settings.py");
    assert_eq!(hits(&index, issue)?[0].0, "queue.py");
    assert_eq!(hits(&index, "retries")?[0].1, "retries");
    for query in [
        format!("{default} in client.py"),
        format!("Find retries in client.py\n{issue}"),
    ] {
        let found = hits(&index, &query)?;
        assert_eq!(found[0].0, "client.py");
        assert!(!found.iter().any(|h| h.0 == "settings.py"));
    }
    fs::write(root.join("settings.py"), "MAX_RETRIES = 1\n")?;
    assert!(!hits(&index, default)?.iter().any(|h| h.0 == "settings.py"));
    git(&root, &["rm", "-q", "--cached", "queue.py"]);
    assert!(!hits(&index, issue)?.iter().any(|h| h.0 == "queue.py"));
    Ok(())
}

#[test]
fn live_verification_rejects_edits_and_symlink_swaps_after_a_cached_read() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("lib.rs"),
        "fn cachedTarget() { let payload = \"cachedNeedleTerm\"; }\n",
    )?;
    fs::write(
        root.join("peer.rs"),
        "fn cachedTarget() { let payload = \"cachedNeedleTerm\"; }\n",
    )?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    assert_eq!(hits(&index, "cachedNeedleTerm")?[0].1, "cachedTarget");
    let deps = index.dependencies("lib.rs")?;
    assert!(deps.stale.is_empty());

    fs::write(
        root.join("lib.rs"),
        "fn editedTarget() { let payload = \"editedNeedleTerm\"; }\n",
    )?;
    let stale = index.search("cachedTarget", 12, false, &[])?;
    assert!(
        stale.hits.iter().all(|hit| hit.location.path != "lib.rs"),
        "{:?}",
        stale
            .hits
            .iter()
            .map(|hit| &hit.location.path)
            .collect::<Vec<_>>()
    );
    assert!(stale.stale.iter().any(|path| path == "lib.rs"));
    assert_eq!(index.dependencies("lib.rs")?.stale, vec!["lib.rs"]);

    fs::write(
        root.join("lib.rs"),
        "fn cachedTarget() { let payload = \"cachedNeedleTerm\"; }\n",
    )?;
    assert_eq!(hits(&index, "cachedNeedleTerm")?[0].1, "cachedTarget");
    #[cfg(unix)]
    {
        fs::remove_file(root.join("lib.rs"))?;
        std::os::unix::fs::symlink(root.join("peer.rs"), root.join("lib.rs"))?;
        let swapped = index.search("cachedTarget", 12, false, &[])?;
        assert!(
            swapped.hits.iter().all(|hit| hit.location.path != "lib.rs"),
            "symlink replacement must not reuse a confined digest"
        );
        assert!(swapped.stale.iter().any(|path| path == "lib.rs"));
    }
    Ok(())
}

#[test]
fn quoted_substring_search_finds_every_file_that_shares_a_blob() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let source = "fn holder() { let payload = \"sharedQuotedNeedle99\"; }\n";
    fs::write(root.join("a.rs"), source)?;
    fs::write(root.join("b.rs"), source)?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let blobs: i64 = db.query_row(
        "SELECT count(DISTINCT r.blob) FROM code_file f JOIN code_blob_ref r ON r.file=f.id WHERE f.project=?",
        [root.to_str().unwrap()],
        |r| r.get(0),
    )?;
    assert_eq!(blobs, 1);
    let found = hits(&index, "\"sharedQuotedNeedle99\"")?;
    let paths: Vec<_> = found.iter().map(|hit| hit.0.as_str()).collect();
    assert!(paths.contains(&"a.rs"), "{paths:?}");
    assert!(paths.contains(&"b.rs"), "{paths:?}");
    Ok(())
}

#[test]
fn implementation_search_keeps_test_neighbors_for_graph_ranking() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("api.rs"),
        "use crate::storage;\nfn entry() { store(); }\n",
    )?;
    fs::write(root.join("storage.rs"), "fn store() {}\n")?;
    fs::write(
        root.join("suite.rs"),
        "#[test] fn exercise() { store(); }\n",
    )?;
    commit(&root);
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let found = hits(&index, "implementation of store")?;
    assert!(
        found
            .iter()
            .any(|hit| hit.0 == "storage.rs" && hit.1 == "store"),
        "{found:?}"
    );
    Ok(())
}
