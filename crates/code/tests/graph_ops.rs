use anyhow::Result;
use memora_code::{CodeIndex, GitRepo};
use rusqlite::Connection;
use std::{fs, path::Path, process::Command, time::Instant};

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .current_dir(root)
            .args(args)
            .status()
            .unwrap()
            .success()
    );
}

fn project(files: &[(&str, &str)]) -> Result<(tempfile::TempDir, Connection)> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "dev"]);
    for (name, src) in files {
        fs::create_dir_all(root.join(name).parent().unwrap())?;
        fs::write(root.join(name), src)?;
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "base"]);
    Ok((tmp, Connection::open_in_memory()?))
}

#[test]
fn git_reader_commit_diff_blob_and_history() -> Result<()> {
    let (tmp, _) = project(&[("lib.rs", "fn alpha() {\n    1;\n}\n")])?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("lib.rs"),
        "fn alpha() {\n    2;\n}\nfn beta() {}\n",
    )?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "edit"]);
    let repo = GitRepo::open(root.to_str().unwrap())?;
    let head = repo.commit("HEAD")?;
    assert_eq!(head.subject, "edit");
    assert_eq!(head.parents.len(), 1);
    let changed = repo.changed_files(&head.parents[0], &head.id)?;
    assert!(changed.iter().any(|f| f.path == "lib.rs"));
    let blob = repo.blob("HEAD", "lib.rs")?.unwrap();
    assert!(blob.contains("fn beta"));
    assert!(!repo.history("HEAD", 8)?.is_empty());
    Ok(())
}

#[test]
fn stable_ids_survive_line_shifts_and_body_edits() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn greet() {\n    1;\n}\n")])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let before = index.def("greet", None)?;
    fs::write(root.join("lib.rs"), "\n\nfn greet() {\n    2;\n}\n")?;
    index.refresh()?;
    let after = index.def("greet", None)?;
    assert_eq!(before.definitions[0].id, after.definitions[0].id);
    assert_ne!(before.definitions[0].start, after.definitions[0].start);
    Ok(())
}

#[test]
fn def_neighbors_impact_and_snapshot_use_the_resolved_graph() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "lib.rs",
            "fn callee() {\n    1;\n}\nfn caller() {\n    callee();\n}\n#[test]\nfn test_caller() {\n    caller();\n}\n",
        ),
        ("other.rs", "fn unrelated() {\n    1;\n}\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let def = index.def("callee", None)?;
    assert_eq!(def.definitions.len(), 1);
    let explained = index.explain("callee", None)?;
    assert!(explained.callers.iter().any(|n| n.symbol.name == "caller"));
    let neighbors = index.graph_neighbors("callee", None, "CALLS", "in", 2)?;
    assert!(
        neighbors
            .neighbors
            .iter()
            .any(|n| n.symbol.name == "caller")
    );
    let impact = index.impact("callee", None, 2)?;
    assert!(impact.dependents_count >= 1);
    assert_eq!(impact.dependents_evidence, "graph");
    assert!(
        impact.tests.iter().any(|t| t.name == "test_caller")
            || impact
                .callers
                .iter()
                .any(|n| n.symbol.is_test || n.symbol.name == "caller")
    );
    let symbols = index.symbols_ndjson(None)?;
    assert!(
        symbols.contains("\"record_type\":\"symbol\"") || symbols.contains("\"name\":\"callee\"")
    );
    let edges = index.edges_ndjson(None, None, Some("CALLS"))?;
    assert!(edges.contains("\"type\":\"CALLS\"") || edges.contains("\"type\": \"CALLS\""));
    let health = index.health()?;
    assert_eq!(health.status, "ok");
    assert!(health.symbols >= 1);
    assert_eq!(health.source_files, health.indexed_files);
    assert_eq!(health.unindexed_files, 0);
    assert_eq!(health.flagged_files, 0);
    let capabilities = memora_code::CodeIndex::capabilities();
    assert!(capabilities.features.iter().any(|f| f == "symbols"));
    for kind in [
        "CALLS",
        "IMPORTS",
        "USES_TYPE",
        "IMPLEMENTS",
        "READS_FIELD",
        "WRITES_FIELD",
        "HANDLES_ROUTE",
        "TESTS",
    ] {
        assert!(
            capabilities.relation_types.iter().any(|item| item == kind),
            "{capabilities:?}"
        );
    }
    let snapshot = index.snapshot_ndjson()?;
    assert!(
        snapshot.contains("\"record_type\":\"symbol\"")
            || snapshot.contains("\"record_type\": \"symbol\"")
    );
    assert!(snapshot.contains("compound-v1:"));
    assert!(
        snapshot.contains("\"record_type\":\"relation\"")
            || snapshot.contains("\"record_type\": \"relation\"")
    );
    assert!(
        snapshot.contains("\"record_type\":\"summary\""),
        "{snapshot}"
    );
    let (info, changes) = index.commit_change("HEAD")?;
    assert_eq!(info.subject, "base");
    assert!(
        changes
            .files
            .iter()
            .flat_map(|f| &f.changes)
            .any(|c| c.kind == "added"),
        "root commit must report introduced symbols: {changes:?}"
    );
    Ok(())
}

#[test]
fn committed_snapshot_uses_revision_graph_and_ignores_worktree_edits() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn committed() {}\n")])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("lib.rs"), "fn working_tree_only() {}\n")?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let snapshot = index.snapshot_revision_ndjson("HEAD")?;
    assert!(
        snapshot.contains("\"view\":\"committed_tree\""),
        "{snapshot}"
    );
    assert!(snapshot.contains("committed"), "{snapshot}");
    assert!(!snapshot.contains("working_tree_only"), "{snapshot}");
    assert!(
        snapshot.contains("\"record_type\":\"summary\""),
        "{snapshot}"
    );
    Ok(())
}

#[test]
fn committed_revision_cache_reuses_exact_tree_and_separates_profiles() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn committed() {}\n")])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());

    let first = index.def_revision("HEAD", "committed", None)?;
    assert_eq!(first.definitions.len(), 1);
    let graph_entries: i64 = db.query_row(
        "SELECT count(*) FROM code_revision_cache WHERE family='graph'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(graph_entries, 1);

    fs::write(root.join("lib.rs"), "fn working_tree_only() {}\n")?;
    let second = index.def_revision("HEAD", "committed", None)?;
    assert_eq!(second.definitions.len(), 1);
    assert!(second.definitions[0].name == "committed");
    let cached_again: i64 = db.query_row(
        "SELECT count(*) FROM code_revision_cache WHERE family='graph'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(cached_again, 1);

    let full = index.snapshot_revision_ndjson_profile("HEAD", memora_code::IndexProfile::Full)?;
    let fast = index.snapshot_revision_ndjson_profile("HEAD", memora_code::IndexProfile::Fast)?;
    let syntax =
        index.snapshot_revision_ndjson_profile("HEAD", memora_code::IndexProfile::SyntaxOnly)?;
    let header: serde_json::Value = serde_json::from_str(full.lines().next().unwrap())?;
    assert_eq!(header["view"], "committed_tree");
    assert!(header["tree"].as_str().is_some_and(|tree| !tree.is_empty()));
    assert!(fast.contains("\"profile\":\"fast\"") || fast.contains("\"profile\": \"fast\""));
    assert!(
        syntax.contains("\"profile\":\"syntax-only\"")
            || syntax.contains("\"profile\": \"syntax-only\"")
    );
    let snapshot_entries: i64 = db.query_row(
        "SELECT count(*) FROM code_revision_cache WHERE family='snapshot'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(snapshot_entries, 3);
    Ok(())
}

#[test]
fn committed_revision_cache_isolated_by_repository_identity() -> Result<()> {
    let (first_tmp, _) = project(&[("lib.rs", "fn same_name() {}\n")])?;
    let (second_tmp, _) = project(&[("lib.rs", "fn same_name() {}\n")])?;
    let first_root = first_tmp.path().canonicalize()?;
    let second_root = second_tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;

    CodeIndex::new(&db, first_root.to_str().unwrap()).def_revision("HEAD", "same_name", None)?;
    CodeIndex::new(&db, second_root.to_str().unwrap()).def_revision("HEAD", "same_name", None)?;

    let entries: i64 = db.query_row(
        "SELECT count(*) FROM code_revision_cache WHERE family='graph'",
        [],
        |row| row.get(0),
    )?;
    assert_eq!(entries, 2);
    Ok(())
}

#[test]
fn committed_interactive_queries_use_the_revision_graph() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn callee() {}\nfn caller() { callee(); }\n")])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("lib.rs"), "fn working_tree_only() {}\n")?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());

    let definition = index.def_revision("HEAD", "callee", None)?;
    assert_eq!(definition.definitions.len(), 1);
    assert_eq!(definition.definitions[0].path, "lib.rs");
    assert_eq!(index.def("callee", None)?.definitions.len(), 0);

    let explained = index.explain_revision("HEAD", "callee", None)?;
    assert!(
        explained
            .callers
            .iter()
            .any(|neighbor| neighbor.symbol.name == "caller")
    );

    let neighbors = index.graph_neighbors_revision("HEAD", "callee", None, "CALLS", "in", 1)?;
    assert!(
        neighbors
            .neighbors
            .iter()
            .any(|neighbor| neighbor.symbol.name == "caller")
    );

    let impact = index.impact_revision("HEAD", "callee", None, 1)?;
    assert!(
        impact
            .callers
            .iter()
            .any(|neighbor| neighbor.symbol.name == "caller")
    );
    assert_eq!(impact.dependents_evidence, "committed_tree_graph");
    Ok(())
}

#[test]
fn snapshot_profiles_declare_and_filter_relation_families() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        "struct Item { value: i32 }\nfn callee() {}\nfn caller() { callee(); }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());

    let full = index.snapshot_revision_ndjson_profile("HEAD", memora_code::IndexProfile::Full)?;
    let fast = index.snapshot_revision_ndjson_profile("HEAD", memora_code::IndexProfile::Fast)?;
    let syntax =
        index.snapshot_revision_ndjson_profile("HEAD", memora_code::IndexProfile::SyntaxOnly)?;

    let full_header: serde_json::Value = serde_json::from_str(full.lines().next().unwrap())?;
    let fast_header: serde_json::Value = serde_json::from_str(fast.lines().next().unwrap())?;
    let syntax_header: serde_json::Value = serde_json::from_str(syntax.lines().next().unwrap())?;
    assert_eq!(full_header["profile"], "full");
    assert_eq!(fast_header["profile"], "fast");
    assert_eq!(syntax_header["profile"], "syntax-only");
    assert!(fast.contains("\"type\":\"CALLS\"") || fast.contains("\"type\": \"CALLS\""));
    assert!(
        !fast.contains("\"type\":\"READS_FIELD\"") && !fast.contains("\"type\": \"READS_FIELD\"")
    );
    assert!(
        !syntax.contains("\"record_type\":\"relation\"")
            && !syntax.contains("\"record_type\": \"relation\"")
    );
    assert!(
        syntax.contains("\"record_type\":\"symbol\"")
            || syntax.contains("\"record_type\": \"symbol\"")
    );
    Ok(())
}

#[test]
fn snapshot_exports_historical_file_cochange_edges() -> Result<()> {
    let (tmp, db) = project(&[("a.rs", "fn a() {}\n"), ("b.rs", "fn b() {}\n")])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("a.rs"), "fn a() { 1; }\n")?;
    fs::write(root.join("b.rs"), "fn b() { 1; }\n")?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "paired edit"]);
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("FILE_CHANGES_WITH"), "{snapshot}");
    assert!(snapshot.contains("file:a.rs"), "{snapshot}");
    assert!(snapshot.contains("file:b.rs"), "{snapshot}");
    Ok(())
}

#[test]
fn neighbors_stay_inside_the_selected_file() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "a.rs",
            "fn work() {\n    1;\n}\nfn caller_a() {\n    work();\n}\n",
        ),
        (
            "b.rs",
            "fn work() {\n    2;\n}\nfn caller_b() {\n    work();\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let neighbors = index.graph_neighbors("work", Some("a.rs"), "CALLS", "in", 1)?;
    assert_eq!(neighbors.definitions.len(), 1);
    assert!(
        neighbors
            .neighbors
            .iter()
            .all(|n| n.symbol.path == "a.rs" && n.symbol.name == "caller_a"),
        "{neighbors:?}"
    );
    Ok(())
}

#[test]
fn body_only_refresh_reparses_one_file_and_relinks_fewer_calls() -> Result<()> {
    let mut files = Vec::new();
    files.push(("hub.rs".to_string(), "fn hub() {\n    1;\n}\n".to_string()));
    for i in 0..12 {
        files.push((
            format!("f{i}.rs"),
            format!("fn f{i}() {{\n    crate_marker();\n}}\nfn crate_marker() {{}}\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, s)| (p.as_str(), s.as_str()))
        .collect();
    let (tmp, db) = project(&refs)?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let full = index.refresh()?;
    assert!(full.parsed >= 13);
    fs::write(root.join("hub.rs"), "fn hub() {\n    2;\n}\n")?;
    let started = Instant::now();
    let incremental = index.refresh()?;
    let elapsed = started.elapsed();
    assert_eq!(incremental.parsed, 1, "{incremental:?}");
    assert_eq!(incremental.updated, 1);
    assert!(incremental.incremental);
    assert!(
        incremental.relinked_calls < full.linked_calls.max(1) || incremental.relinked_calls <= 4,
        "incremental relink {} vs full linked {}",
        incremental.relinked_calls,
        full.linked_calls
    );
    let _ = elapsed;
    fs::write(
        root.join("hub.rs"),
        "fn hub() {\n    2;\n}\nfn added() {\n    hub();\n}\n",
    )?;
    let added = index.refresh()?;
    assert_eq!(added.parsed, 1);
    assert_eq!(added.updated, 1);
    let def = index.def("added", None)?;
    assert_eq!(def.definitions.len(), 1);
    let impact = index.impact("hub", None, 1)?;
    assert!(
        impact.callers.iter().any(|n| n.symbol.name == "added"),
        "{impact:?}"
    );
    Ok(())
}

#[test]
fn importers_do_not_inflate_with_unrelated_symbols() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/lib.rs",
            "pub mod api;\npub fn target() {\n    1;\n}\npub fn unrelated() {\n    2;\n}\n",
        ),
        (
            "src/api.rs",
            "use crate::target;\npub fn uses() {\n    target();\n}\npub fn idle_a() {\n    1;\n}\npub fn idle_b() {\n    2;\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let impact = index.impact("target", Some("src/lib.rs"), 1)?;
    assert!(
        impact.importers.len() <= 2,
        "importing file symbols inflated importers: {impact:?}"
    );
    assert!(
        impact
            .importers
            .iter()
            .all(|s| s.path == "src/api.rs" && (s.name == "uses" || s.kind == "file")),
        "{impact:?}"
    );
    assert!(
        impact.dependents_count < 4,
        "dependents_count inflated: {impact:?}"
    );
    let unrelated = index.impact("unrelated", Some("src/lib.rs"), 1)?;
    assert!(
        unrelated.importers.is_empty(),
        "wildcard-free named import should not attach unrelated: {unrelated:?}"
    );
    Ok(())
}

#[test]
fn wildcard_import_does_not_match_unrelated_target_symbols() -> Result<()> {
    let (tmp, db) = project(&[
        (
            "src/lib.rs",
            "pub mod api;\npub fn target() {\n    1;\n}\npub fn unrelated() {\n    2;\n}\n",
        ),
        (
            "src/api.rs",
            "use crate::*;\npub fn uses() {\n    target();\n}\npub fn idle() {\n    3;\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let unrelated = index.impact("unrelated", Some("src/lib.rs"), 1)?;
    assert!(
        unrelated
            .importers
            .iter()
            .all(|s| s.name != "idle" && s.name != "uses"),
        "{unrelated:?}"
    );
    Ok(())
}

#[test]
fn revision_diff_resolves_cross_file_imported_calls() -> Result<()> {
    let (tmp, db) = project(&[
        ("src/lib.rs", "pub mod util;\npub mod app;\n"),
        ("src/util.rs", "pub fn work() {\n    1;\n}\n"),
        (
            "src/app.rs",
            "use crate::util::work;\npub fn run() {\n    work();\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("src/util.rs"), "pub fn work() {\n    2;\n}\n")?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "edit work"]);
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let (_, changes) = index.commit_change("HEAD")?;
    let work = changes
        .files
        .iter()
        .flat_map(|f| &f.changes)
        .find(|c| c.name == "work")
        .expect("work change");
    assert!(
        work.dependents_count >= 1,
        "cross-file imported call was not resolved: {changes:?}"
    );
    Ok(())
}

#[test]
fn batch_blob_reads_do_not_deadlock_and_skip_oversized_files() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "user.email", "dev@example.com"]);
    git(root, &["config", "user.name", "dev"]);
    let mut paths = Vec::new();
    for i in 0..240 {
        let name = format!("f{i}.rs");
        fs::write(
            root.join(&name),
            format!("fn f{i}() {{\n    {}\n}}\n", "x".repeat(2048)),
        )?;
        paths.push(name);
    }
    fs::write(
        root.join("huge.rs"),
        format!("fn huge() {{}}\n{}", "y".repeat(1_200_000)),
    )?;
    paths.push("huge.rs".into());
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "many"]);
    let repo = GitRepo::open(root.canonicalize()?.to_str().unwrap())?;
    let started = Instant::now();
    let blobs = repo.blobs("HEAD", &paths)?;
    assert!(started.elapsed().as_secs() < 20, "batch blob read stalled");
    assert_eq!(blobs.len(), 240);
    assert!(blobs.get("f0.rs").unwrap().contains("fn f0"));
    assert!(!blobs.contains_key("huge.rs"));
    Ok(())
}

#[test]
fn same_line_calls_keep_distinct_revision_targets() -> Result<()> {
    let (tmp, db) = project(&[(
        "lib.rs",
        "fn alpha() {}\nfn beta() {}\nfn caller() { alpha(); beta(); }\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("lib.rs"),
        "fn alpha() { let _ = 1; }\nfn beta() { let _ = 2; }\nfn caller() { alpha(); beta(); }\n",
    )?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "edit bodies"]);
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let (_, changes) = index.commit_change("HEAD")?;
    let alpha = changes
        .files
        .iter()
        .flat_map(|f| &f.changes)
        .find(|c| c.name == "alpha")
        .expect("alpha");
    let beta = changes
        .files
        .iter()
        .flat_map(|f| &f.changes)
        .find(|c| c.name == "beta")
        .expect("beta");
    assert_eq!(alpha.dependents_count, 1, "{changes:?}");
    assert_eq!(beta.dependents_count, 1, "{changes:?}");
    Ok(())
}

#[test]
fn vendor_directories_are_skipped_during_indexing() -> Result<()> {
    let (tmp, db) = project(&[
        ("src/lib.rs", "pub fn kept() {}\n"),
        ("vendor/dep.rs", "pub fn vendored_symbol() {}\n"),
        ("desktop/vendor/lib.rs", "pub fn nested_vendor() {}\n"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let snapshot = index.snapshot_ndjson()?;
    assert!(snapshot.contains("kept"), "{snapshot}");
    assert!(!snapshot.contains("vendored_symbol"), "{snapshot}");
    assert!(!snapshot.contains("nested_vendor"), "{snapshot}");
    let repo = GitRepo::open(root.to_str().unwrap())?;
    let files = repo.source_files("HEAD")?;
    assert!(files.iter().any(|p| p == "src/lib.rs"));
    assert!(files.iter().all(|p| !p.contains("vendor/")));
    Ok(())
}

#[test]
fn duplicate_symbol_body_edit_stays_on_the_incremental_relink_path() -> Result<()> {
    let (tmp, db) = project(&[(
        "dup.rs",
        "fn twin() {\n    1;\n}\nfn twin() {\n    2;\n}\nfn other() {\n    3;\n}\n",
    )])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    let full = index.refresh()?;
    fs::write(
        root.join("dup.rs"),
        "fn twin() {\n    1;\n}\nfn twin() {\n    4;\n}\nfn other() {\n    3;\n}\n",
    )?;
    let incremental = index.refresh()?;
    assert_eq!(incremental.parsed, 1, "{incremental:?}");
    assert!(incremental.incremental);
    assert!(
        incremental.relinked_calls <= full.linked_calls,
        "duplicate IDs forced a wider relink: {incremental:?} vs {full:?}"
    );
    let twin = index.def("twin", Some("dup.rs"))?;
    assert_eq!(twin.definitions.len(), 2, "{twin:?}");
    assert!(twin.definitions.iter().any(|d| d.id.ends_with("#2")));
    Ok(())
}

#[test]
fn health_reports_an_unindexed_eligible_source_file() -> Result<()> {
    let (tmp, db) = project(&[("lib.rs", "fn indexed() {\n    1;\n}\n")])?;
    let root = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, root.to_str().unwrap());
    index.refresh()?;
    let before = index.health()?;
    assert_eq!(before.unindexed_files, 0);
    assert_eq!(before.source_files, before.indexed_files);
    fs::write(root.join("extra.rs"), "fn extra() {\n    2;\n}\n")?;
    git(&root, &["add", "extra.rs"]);
    let health = index.health()?;
    assert_eq!(health.source_files, before.source_files + 1);
    assert_eq!(health.indexed_files, before.indexed_files);
    assert_eq!(health.unindexed_files, 1);
    assert!(health.flagged_files >= 1);
    assert_eq!(health.status, "degraded");
    assert!(
        health
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "W_INDEX_MISSING" && diagnostic.path == "extra.rs")
    );
    Ok(())
}

#[test]
fn ts_and_tsx_with_the_same_bytes_keep_separate_parses() -> Result<()> {
    let src = "function view() { return <div>hi</div>; }\n";
    let tsx = memora_code::RevisionGraph::from_sources("tsx", &[("view.tsx", src)])?;
    assert!(
        tsx.symbols.iter().any(|s| s.name == "view"),
        "{:?}",
        tsx.symbols
    );
    let ts = memora_code::RevisionGraph::from_sources("ts", &[("view.ts", src)]);
    assert!(
        ts.as_ref()
            .map(|graph| graph.symbols.iter().all(|s| s.name != "view"))
            .unwrap_or(true),
        "tsx parse was reused for .ts: {ts:?}"
    );
    Ok(())
}
