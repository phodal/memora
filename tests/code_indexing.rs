//! Git/SQLite integration, including a deterministic cancellation between files.
#![cfg(feature = "code")]
use anyhow::{Result, ensure};
use memora::{Center, code::TrackedTree};
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    assert!(
        Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn a_cancelled_parallel_refresh_leaves_the_prior_snapshot_intact() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for i in 0..64 {
        fs::write(
            root.join(format!("file{i}.rs")),
            format!("fn old{i}() {{}}"),
        )?;
    }
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let initial = TrackedTree::read(db.project())?;
    assert_eq!(index.refresh()?.updated, 64);
    for i in 0..64 {
        fs::write(
            root.join(format!("file{i}.rs")),
            format!("fn version_two_{i}() {{}}"),
        )?;
    }
    let next = TrackedTree::read(db.project())?;
    assert!(initial != next);
    let aborted = index.refresh_tree(&next, |n, _| {
        ensure!(n < 5, "test interruption");
        Ok(())
    });
    assert!(aborted.is_err());
    assert_eq!(
        db.connection().query_row(
            "SELECT count(*) FROM code_symbol WHERE name LIKE 'old%'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        64
    );
    assert_eq!(index.refresh()?.updated, 64);
    assert_eq!(index.refresh()?.reused, 64);
    assert_eq!(
        index.search("version_two_49", 1, false, &[])?.hits[0]
            .location
            .path,
        "file49.rs"
    );
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn chunk_reuse_matches_the_model_input_and_survives_line_shifts() -> Result<()> {
    use memora::embedding::{DIM, MODEL};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("test.rs");
    let old =
        "// original\nfn keep() {}\nfn change() { run(); }\nfn wrong_model(){}\nfn malformed(){}\n";
    fs::write(&file, old)?;
    git(&root, &["add", "test.rs"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    assert_eq!(index.refresh()?.chunks, 4);
    let sql = db.connection();
    let mut sample = vec![0u8; DIM * 4];
    sample[..4].copy_from_slice(&1.0f32.to_le_bytes());
    sql.execute(
        "UPDATE code_chunk SET vector=?1,model=?2",
        rusqlite::params![sample, MODEL],
    )?;
    sql.execute(
        "UPDATE code_chunk SET model='other' WHERE body LIKE '%wrong_model%'",
        [],
    )?;
    sql.execute(
        "UPDATE code_chunk SET vector=X'01' WHERE body LIKE '%malformed%'",
        [],
    )?;
    fs::write(&file, format!("\n\n{}", old.replace("run();", "stop();")))?;
    let report = index.refresh()?;
    assert_eq!((report.updated, report.reused_vectors), (1, 1));
    assert_eq!(report.changed_paths, ["test.rs"]);
    assert_eq!(
        sql.query_row(
            "SELECT first_line,vector FROM code_chunk WHERE body LIKE '%keep%'",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        )?,
        (4, sample)
    );
    assert_eq!(index.vector_queue(&[], &[])?.progress().chunk_vectors, 1);
    fs::write(&file, old.replace("original", "revised"))?;
    assert_eq!(index.refresh()?.reused_vectors, 0);
    sql.execute(
        "UPDATE code_chunk SET vector=zeroblob(4096),model=?",
        [MODEL],
    )?;
    git(&root, &["mv", "test.rs", "other.rs"]);
    let moved = index.refresh()?;
    assert_eq!(
        (moved.updated, moved.removed, moved.reused_vectors),
        (1, 1, 0)
    );
    assert_eq!(index.vector_queue(&[], &[])?.progress().chunk_vectors, 0);
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn editing_inside_a_long_definition_keeps_its_other_passages() -> Result<()> {
    use memora::embedding::MODEL;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("large.rs");
    let body = (0..260)
        .map(|i| format!("    log_item({i:03});\n"))
        .collect::<String>();
    let source = format!("fn report() {{\n{body}}}\n");
    fs::write(&file, &source)?;
    git(&root, &["add", "large.rs"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let first = index.refresh()?;
    assert_eq!(first.symbols, 1);
    assert!(first.chunks > 3);
    let seed = || {
        db.connection().execute(
            "UPDATE code_chunk SET vector=zeroblob(4096), model=?",
            [MODEL],
        )
    };
    seed()?;
    let edited = source.replace("log_item(130)", "log_item(999)");
    fs::write(&file, &edited)?;
    let changed = index.refresh()?;
    assert_eq!(changed.chunks, first.chunks);
    assert_eq!(changed.reused_vectors, first.chunks - 1);
    let mut queue = index.vector_queue(&changed.changed_paths, &[])?;
    let result = queue.step(8, |texts| {
        assert!(texts[0].contains("log_item(999)"));
        assert_eq!(
            texts
                .iter()
                .filter(|s| !s.contains("Responsibilities:"))
                .count(),
            1
        );
        anyhow::bail!("checked inputs")
    });
    assert_eq!(result.unwrap_err().to_string(), "checked inputs");
    seed()?;
    // The first line is context for all continuation passages.
    fs::write(
        &file,
        edited.replace("fn report()", "fn report(flag: bool)"),
    )?;
    assert_eq!(index.refresh()?.reused_vectors, 0);
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn priority_queue_retries_without_sending_unrelated_or_sensitive_chunks() -> Result<()> {
    use memora::code::Priority;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for file in ["a.rs", "b.rs", "c.rs", "ghp_private.rs"] {
        fs::write(root.join(file), "fn start() {}\nfn finish() {}")?;
    }
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let mut queue = index.vector_queue(&["c.rs".into()], &["b.rs"])?;
    for _ in 0..2 {
        assert_eq!(queue.priority(), Some(Priority::Changed));
        let error = queue.step(8, |texts| {
            let paths = texts
                .iter()
                .map(|t| t.split_whitespace().next().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(paths, ["c.rs", "c.rs"]);
            anyhow::bail!("inference interrupted")
        });
        assert_eq!(error.unwrap_err().to_string(), "inference interrupted");
        let p = queue.progress();
        assert_eq!((p.chunk_vectors, p.module_vectors, p.skipped), (0, 0, 0));
    }
    let mut recent = index.vector_queue(&[], &["b.rs"])?;
    assert_eq!(recent.priority(), Some(Priority::Recent));
    let err = recent.step(8, |texts| {
        assert_eq!(texts.len(), 1);
        assert!(texts[0].starts_with("b.rs "));
        anyhow::bail!("recent")
    });
    assert_eq!(err.unwrap_err().to_string(), "recent");
    let mut overview = index.vector_queue(&[], &[])?;
    assert_eq!(overview.priority(), Some(Priority::Overview));
    let err = overview.step(8, |texts| {
        let paths = texts
            .iter()
            .map(|t| t.split_whitespace().next().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(paths, ["a.rs", "b.rs", "c.rs"]);
        anyhow::bail!("overview")
    });
    assert_eq!(err.unwrap_err().to_string(), "overview");
    Ok(())
}

#[cfg(feature = "web")]
#[test]
fn an_edit_during_inference_cannot_attach_a_vector_to_a_recycled_row_id() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let b = root.join("b.rs");
    fs::write(root.join("a.rs"), "fn first() {}\n")?;
    fs::write(&b, "fn old() {}\n")?;
    git(&root, &["add", "a.rs", "b.rs"]);
    let db = Center::open(root.join("db"), &root)?;
    let other = Center::open(root.join("db"), &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let mut queue = index.vector_queue(&[], &[])?;
    let id = || {
        db.connection().query_row(
            "SELECT id FROM code_chunk WHERE body!='fn first() {}'",
            [],
            |r| r.get::<_, i64>(0),
        )
    };
    let old_id = id()?;
    let result = queue.step(4, |texts| {
        assert_eq!(texts.len(), 2);
        assert!(texts[1].contains("fn old()"));
        // A second writer can finish before the network request returns.
        fs::write(&b, "fn replacement() {}\n")?;
        other.engine().code_index().refresh()?;
        assert_eq!(id()?, old_id);
        encode(texts)
    });
    assert_eq!(
        result.unwrap_err().to_string(),
        "code index changed during inference"
    );
    // The first row in the rejected batch must also roll back.
    let mut fresh = index.vector_queue(&[], &[])?;
    assert_eq!(fresh.progress().chunk_vectors, 0);
    while fresh.priority().is_some() {
        fresh.step(4, encode)?;
    }
    let progress = fresh.progress();
    assert_eq!((progress.chunk_vectors, progress.module_vectors), (2, 2));
    Ok(())
}

#[test]
fn ignore_rules_hide_force_added_sources_before_and_after_refresh() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir(root.join("src"))?;
    fs::write(root.join("src/private.rs"), "fn restricted_token() {}\n")?;
    fs::write(root.join("src/public.rs"), "fn exposed_name() {}\n")?;
    fs::write(root.join("src/untracked.rs"), "fn invisible() {}\n")?;
    fs::write(root.join("build.rs"), "fn important_build_step() {}\n")?;
    fs::write(root.join("ignored.rs"), "fn excluded_by_info() {}\n")?;
    fs::write(root.join(".git/info/exclude"), "ignored.rs\n")?;
    fs::write(
        root.join("src/.gitignore"),
        "*.rs\n!public.rs\n!untracked.rs\n",
    )?;
    git(
        &root,
        &[
            "add",
            "-f",
            "src/private.rs",
            "src/public.rs",
            "build.rs",
            "ignored.rs",
        ],
    );
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let find = |q| index.search(q, 8, false, &[]);
    let hit = find("exposed_name")?;
    assert!(hit.literal_only);
    assert_eq!(hit.hits[0].location.kind, "text");
    for query in ["invisible", "restricted_token", "excluded_by_info"] {
        assert!(find(query)?.hits.is_empty());
    }
    assert_eq!(index.refresh()?.updated, 2);
    assert!(!find("important_build_step")?.literal_only);
    assert!(find("restricted_token")?.hits.is_empty());
    fs::write(root.join("src/.gitignore"), "public.rs\n")?;
    assert!(find("exposed_name")?.hits.is_empty());
    let updated = index.refresh()?;
    assert_eq!(
        (updated.updated, updated.removed, updated.reused),
        (1, 1, 1)
    );
    assert_eq!(
        find("restricted_token")?.hits[0].location.path,
        "src/private.rs"
    );
    assert!(find("invisible")?.hits.is_empty());
    Ok(())
}

#[cfg(feature = "web")]
fn serve_once(count: usize) -> Result<(u16, std::thread::JoinHandle<Result<()>>)> {
    use memora::embedding::{DIM, MODEL};
    use std::time::Duration;
    let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!("{e}"))?;
    let port = server.server_addr().to_ip().unwrap().port();
    let data = (0..count)
        .map(|i| serde_json::json!({"index": i, "embedding": vec![1; DIM]}))
        .collect::<Vec<_>>();
    let body = serde_json::json!({"model": MODEL, "data": data}).to_string();
    let responder = std::thread::spawn(move || -> Result<()> {
        loop {
            let req = server.recv_timeout(Duration::from_secs(3))?.unwrap();
            let url = req.url().to_string();
            if url == "/v1/models" {
                req.respond(tiny_http::Response::from_string(
                    r#"{"data":[{"id":"Qwen3-Embedding-0.6B-Q8_0","owned_by":"llamacpp"}]}"#,
                ))?;
                continue;
            }
            if url == "/props" {
                req.respond(tiny_http::Response::from_string(
                    r#"{"model_alias":"Qwen3-Embedding-0.6B-Q8_0","build_info":"fixture","total_slots":1}"#,
                ))?;
                continue;
            }
            req.respond(tiny_http::Response::from_string(body))?;
            return Ok(());
        }
    });
    Ok((port, responder))
}

#[cfg(feature = "web")]
fn encode(texts: &[&str]) -> Result<Vec<memora::embedding::Unit>> {
    use memora::embedding;
    let (port, responder) = serve_once(texts.len())?;
    let result = embedding::encode(&embedding::client(3), port, texts);
    responder.join().unwrap()?;
    result
}

#[cfg(feature = "web")]
#[test]
fn automatic_cache_is_scoped_to_git_weights_and_representation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let root = home.join("main");
    let linked = home.join("linked");
    let other = home.join("other");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("a.rs"),
        "fn first() { compute(); }\nfn second() {}\n",
    )?;
    git(&root, &["add", "a.rs"]);
    git(
        &root,
        &[
            "-c",
            "user.email=test@example.org",
            "-c",
            "user.name=Test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "example",
        ],
    );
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
    git(&home, &["clone", "-q", "main", "other"]);
    let db = home.join("index.sqlite");
    let bind = |project: &Path, weights: u8| -> Result<(Center, usize)> {
        let center = Center::open(&db, project)?;
        let engine = center.engine();
        let index = engine.code_index();
        let tree = TrackedTree::read(center.project())?;
        index.refresh_tree(&tree, |_, _| Ok(()))?;
        let count = index.bind_worktree(&tree, &[weights; 32], || Ok(()))?;
        Ok((center, count))
    };
    let (a, hits) = bind(&root, 1)?;
    assert_eq!(hits, 0);
    let engine = a.engine();
    let index = engine.code_index();
    let mut queue = index.automatic_queue(&[], &[])?;
    while let Some(batch) = queue.take(false, 32, 3000)? {
        let texts = batch.texts();
        assert!(!texts.iter().any(|s| s.contains("compute();")));
        let vectors = encode(&texts)?;
        queue.commit(batch, vectors)?;
    }
    let progress = queue.progress();
    assert_eq!(
        (
            progress.symbol_vectors,
            progress.module_vectors,
            progress.chunk_vectors
        ),
        (2, 1, 0)
    );
    let (b, hits) = bind(&linked, 1)?;
    assert_eq!(hits, 3);
    assert!(
        b.engine()
            .code_index()
            .automatic_queue(&[], &[])?
            .priority()
            .is_none()
    );
    assert_eq!(bind(&other, 1)?.1, 0);
    assert_eq!(bind(&linked, 2)?.1, 0);
    assert_eq!(bind(&linked, 1)?.1, 3);
    fs::write(
        linked.join("a.rs"),
        "\nfn first() { different(); }\nfn second() {}\n",
    )?;
    let report = b.engine().code_index().refresh()?;
    assert_eq!(report.cache_hits, 1);
    assert_eq!(
        b.engine()
            .code_index()
            .search("second", 1, false, &[])?
            .hits[0]
            .location
            .start,
        3
    );
    assert_eq!(
        index.search("second", 1, false, &[])?.hits[0]
            .location
            .start,
        2
    );
    fs::write(linked.join(".gitignore"), "a.rs\n")?;
    assert_eq!(b.engine().code_index().refresh()?.removed, 1);
    assert!(
        b.engine()
            .code_index()
            .automatic_queue(&[], &[])?
            .priority()
            .is_none()
    );
    assert_eq!(
        index.automatic_queue(&[], &[])?.progress().symbol_vectors,
        2
    );
    assert_eq!(
        a.connection().query_row(
            "SELECT count(*) FROM code_vector WHERE vector IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        3
    );
    Ok(())
}

#[cfg(feature = "web")]
#[test]
fn demand_is_durable_bounded_and_cannot_overwrite_a_new_binding() -> Result<()> {
    use memora::code::Priority;
    let home = tempfile::tempdir()?;
    let root = home.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("code.rs");
    fs::write(&file, "fn choose() { old_call(); }\nfn stable() {}\n")?;
    fs::write(root.join("ghp_private.rs"), "fn filtered(){}")?;
    git(&root, &["add", "code.rs", "ghp_private.rs"]);
    let db = root.join("index.sqlite");
    let center = Center::open(&db, &root)?;
    let other = Center::open(&db, &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    let tree = TrackedTree::read(center.project())?;
    index.refresh()?;
    index.bind_worktree(&tree, &[4; 32], || Ok(()))?;
    let mut bulk = index.automatic_queue(&[], &[])?;
    let work = bulk.take(false, 32, 3000)?.unwrap();
    let input = work.texts();
    assert_eq!(input.len(), 1);
    assert!(!input[0].contains("old_call();"));
    let vectors = encode(&input)?;
    // A late revocation rolls back the transaction and preserves progress.
    let before = bulk.progress().symbol_vectors;
    assert!(bulk.commit_if(work, vectors, || false).is_err());
    assert_eq!(bulk.progress().symbol_vectors, before);
    let mut bulk = index.automatic_queue(&[], &[])?;
    let work = bulk.take(false, 32, 3000)?.unwrap();
    assert_eq!(work.priority(), Priority::Overview);
    let vectors = encode(&work.texts())?;
    bulk.commit(work, vectors)?;
    assert_eq!(bulk.progress().skipped, 2);
    let sql = center.connection();
    let ask = || {
        sql.execute(
            "UPDATE code_ref SET wanted=1 WHERE chunk IN
        (SELECT id FROM code_chunk WHERE body LIKE 'fn choose%')",
            [],
        )
    };
    assert_eq!(ask()?, 1);
    bulk.poll_requests()?;
    assert_eq!(bulk.priority(), Some(Priority::Demand));
    assert!(bulk.take(true, 32, 3000)?.is_none());
    let mut queue = index.automatic_queue(&[], &[])?;
    let body = queue.take(false, 32, 3000)?.unwrap();
    assert_eq!(body.priority(), Priority::Demand);
    assert!(body.texts()[0].contains("old_call();"));
    queue.retry(body);
    queue.poll_requests()?;
    assert_eq!(queue.progress().pending_chunks, 1);
    let batch = queue.take(false, 32, 3000)?.unwrap();
    let vectors = encode(&batch.texts())?;
    fs::write(&file, "fn choose() { new_call(); }\nfn stable() {}\n")?;
    other.engine().code_index().refresh()?;
    assert!(queue.commit(batch, vectors).is_err());
    let mut fresh = index.automatic_queue(&[], &[])?;
    assert_eq!(fresh.progress().pending_chunks, 0);
    ask()?;
    fresh.poll_requests()?;
    let batch = fresh.take(false, 32, 3000)?.unwrap();
    assert!(batch.texts()[0].contains("new_call();"));
    let vectors = encode(&batch.texts())?;
    fresh.commit(batch, vectors)?;
    assert_eq!(
        (
            fresh.progress().chunk_vectors,
            fresh.progress().pending_chunks
        ),
        (1, 0)
    );
    assert_eq!(
        sql.query_row(
            "SELECT count(*) FROM code_vector v WHERE NOT EXISTS
        (SELECT 1 FROM code_ref WHERE input=v.id)",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    Ok(())
}

#[cfg(feature = "web")]
#[test]
fn only_successful_hybrid_hits_enqueue_the_first_eight_passages() -> Result<()> {
    use memora::{ContextEngine, code::Priority};
    use memora_memory::models::Settings;
    let home = tempfile::tempdir()?;
    let root = home.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("code.rs"),
        (0..12)
            .map(|i| format!("fn compute_{i}() {{ run(); }}\n"))
            .collect::<String>(),
    )?;
    git(&root, &["add", "code.rs"]);
    let db = root.join("index.sqlite");
    let center = Center::open(&db, &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    let tree = TrackedTree::read(center.project())?;
    index.refresh()?;
    let (probe, probe_server) = serve_once(1)?;
    let space = memora::model::resolve_embedding_space(&memora::model::client(2), probe)?;
    let _ = memora::embedding::encode(&memora::embedding::client(3), probe, &["probe"]);
    probe_server.join().unwrap()?;
    index.bind_worktree_backend(
        &tree,
        &space.weights,
        space.namespace_backend(),
        space.legacy_llama,
        || Ok(()),
    )?;
    let mut bulk = index.automatic_queue(&[], &[])?;
    while let Some(batch) = bulk.take(false, 32, 3000)? {
        let vectors = encode(&batch.texts())?;
        bulk.commit(batch, vectors)?;
    }
    let pending =
        || -> Result<usize> { Ok(index.automatic_queue(&[], &[])?.progress().pending_chunks) };
    assert!(!index.search("compute", 12, false, &[])?.semantic);
    assert_eq!(pending()?, 0);
    let run = |conn: &rusqlite::Connection| -> Result<()> {
        let engine = ContextEngine::new(conn, center.project());
        let idx = engine.code_index();
        let (embedding, server) = serve_once(1)?;
        Settings {
            embedding,
            ..Settings::default()
        }
        .save(center.connection())?;
        let result = idx.search("compute", 12, true, &[])?;
        server.join().unwrap()?;
        assert!(result.semantic);
        assert_eq!(result.hits.len(), 12);
        Ok(())
    };
    let ro =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    run(&ro)?;
    assert_eq!(pending()?, 0);
    run(center.connection())?;
    assert_eq!(pending()?, 8);
    run(center.connection())?;
    assert_eq!(pending()?, 8);
    let resumed = Center::open(&db, &root)?;
    let engine = resumed.engine();
    let other = engine.code_index();
    let mut queue = other.automatic_queue(&[], &[])?;
    assert_eq!(queue.priority(), Some(Priority::Demand));
    assert!(queue.take(true, 32, 3000)?.is_none());
    let first = queue.take(false, 32, 3000)?.unwrap();
    assert_eq!(first.texts().len(), 8);
    queue.retry(first);
    let retry = queue.take(false, 32, 3000)?.unwrap();
    assert_eq!(retry.texts().len(), 8);
    let vectors = encode(&retry.texts())?;
    queue.commit(retry, vectors)?;
    assert_eq!(pending()?, 0);
    assert_eq!(queue.progress().chunk_vectors, 8);
    run(center.connection())?;
    assert_eq!(pending()?, 0);
    Ok(())
}

#[cfg(feature = "web")]
#[test]
fn cached_matrix_applies_new_bodies_and_forgets_rebound_projects() -> Result<()> {
    use memora::{code::VectorCache, embedding::Unit};
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("main.rs"), "fn calculate() { run(); }")?;
    git(&root, &["add", "main.rs"]);
    let center = Center::open(root.join("test.sqlite"), &root)?;
    let engine = center.engine();
    let cache = VectorCache::default();
    let encoder = |_: u16, text: &str| -> Result<Unit> {
        assert!(!text.contains("ghp_"));
        Ok(encode(&[text])?.remove(0))
    };
    let index = engine
        .code_index()
        .with_cache(&cache)
        .with_query_encoder(&encoder);
    index.refresh()?;
    let tree = TrackedTree::read(center.project())?;
    index.bind_worktree(&tree, &[1; 32], || Ok(()))?;
    let mut queue = index.automatic_queue(&[], &[])?;
    while let Some(batch) = queue.take(false, 32, 3000)? {
        let values = encode(&batch.texts())?;
        queue.commit(batch, values)?;
    }
    let sql = center.connection();
    // The test query is a unit vector with all coordinates equal to 1/32.
    let weak = (0..1024)
        .flat_map(|n| {
            if n < 768 {
                (1.0f32 / 32.).to_le_bytes()
            } else {
                (-1.0f32 / 32.).to_le_bytes()
            }
        })
        .collect::<Vec<u8>>();
    sql.execute("UPDATE code_vector SET vector=? WHERE id IN (SELECT input FROM code_ref WHERE symbol IS NOT NULL)",[weak])?;
    // Bare unique names need no embedding or on-demand body. A behavior
    // question must still exercise the matrix, including invalidation.
    let exact = index.search("calculate", 1, true, &[])?;
    assert!(!exact.semantic && !exact.offline);
    assert_eq!(exact.hits[0].location.name, "calculate");
    let lookup = || index.search("calculate value", 1, true, &[]);
    assert!(!index.search("ghp_probe", 1, true, &[])?.semantic);
    assert_eq!(lookup()?.hits[0].similarity, Some(0.5));
    queue.poll_requests()?;
    let batch = queue.take(false, 32, 3000)?.unwrap();
    let values = encode(&batch.texts())?;
    queue.commit(batch, values)?;
    assert_eq!(lookup()?.hits[0].similarity, Some(1.));
    fs::write(root.join(".gitignore"), "main.rs\n")?;
    assert!(lookup()?.hits.is_empty());
    fs::write(root.join(".gitignore"), "")?;
    fs::write(root.join("main.rs"), "fn other_symbol() {}")?;
    assert!(lookup()?.hits.is_empty());
    index.refresh()?;
    index.bind_worktree(&TrackedTree::read(center.project())?, &[2; 32], || Ok(()))?;
    assert!(!lookup()?.semantic);
    assert_eq!(
        sql.query_row("SELECT count(*) FROM memory", [], |r| r.get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[cfg(feature = "web")]
#[test]
fn refinement_goes_past_eight_and_shares_the_completed_body_set() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for i in 0..20 {
        fs::write(
            root.join(format!("area{i}.rs")),
            format!("fn compute_{i}() {{ run(); }}"),
        )?;
    }
    git(&root, &["add", "."]);
    let db = root.join("index.sqlite");
    let center = Center::open(&db, &root)?;
    let engine = center.engine();
    let encoder = |_: u16, text: &str| Ok(encode(&[text])?.remove(0));
    let index = engine
        .code_index()
        .with_query_encoder(&encoder)
        .with_refinement(true);
    index.refresh()?;
    index.bind_worktree(&TrackedTree::read(center.project())?, &[9; 32], || Ok(()))?;
    let mut queue = index.automatic_queue(&[], &[])?;
    while let Some(batch) = queue.take(false, 32, 3000)? {
        let values = encode(&batch.texts())?;
        queue.commit(batch, values)?;
    }
    let reader = || index.search("compute", 3, true, &[]);
    // Exercise an active worker with startup complete before the reader
    // submits its only request. Parallel test load can delay the foreground
    // request, so the worker polling assertion remains deliberately bounded.
    let (ready, started) = std::sync::mpsc::sync_channel(0);
    let worker = std::thread::spawn(move || -> Result<usize> {
        let other = Center::open(db, &root)?;
        let engine = other.engine();
        let index = engine.code_index();
        let mut work = index.automatic_queue(&[], &[])?;
        ready.send(())?;
        let start = std::time::Instant::now();
        while work.priority().is_none() {
            ensure!(
                // Keep the polling assertion bounded while allowing ordinary
                // parallel test load to finish.
                start.elapsed() < std::time::Duration::from_secs(60),
                "missing body request"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
            work.poll_requests()?;
        }
        while let Some(batch) = work.take(false, 32, 3000)? {
            let values = encode(&batch.texts())?;
            work.commit(batch, values)?;
        }
        Ok(work.progress().chunk_vectors)
    });
    started.recv()?;
    let result = reader()?;
    assert_eq!(worker.join().unwrap()?, 16);
    assert_eq!(result.hits.len(), 3);
    assert_eq!(
        serde_json::to_string(&result)?,
        serde_json::to_string(&reader()?)?
    );
    assert_eq!(
        index.automatic_queue(&[], &[])?.progress().pending_chunks,
        0
    );
    Ok(())
}

#[test]
fn blob_reuse_tracks_language_working_bytes_and_extractor_version() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let source = "function oldName() { return 42; }";
    fs::write(root.join("a.js"), source)?;
    git(&root, &["add", "a.js"]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    assert_eq!(index.refresh()?.parsed, 1);
    git(&root, &["mv", "a.js", "b.js"]);
    fs::write(root.join("c.ts"), source)?;
    git(&root, &["add", "c.ts"]);
    let report = index.refresh()?;
    assert_eq!((report.blob_hits, report.parsed, report.removed), (1, 1, 1));
    fs::write(root.join("b.js"), "function dirtyName() {}")?;
    assert_eq!(index.refresh()?.parsed, 1);
    let result = index.search("dirtyName", 1, false, &[])?;
    assert_eq!(result.hits[0].location.path, "b.js");
    db.connection()
        .execute("UPDATE code_blob SET version=zeroblob(32)", [])?;
    assert_eq!(index.refresh()?.parsed, 2);
    fs::write(root.join(".gitignore"), "*.js\n*.ts\n")?;
    assert_eq!(index.refresh()?.removed, 2);
    let n: i64 = db
        .connection()
        .query_row("SELECT count(*) FROM code_blob", [], |r| r.get(0))?;
    assert_eq!(n, 0);
    Ok(())
}

#[test]
fn positional_trigrams_verify_partial_names_and_body_offsets() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("a.rs"),
        "fn AppChatScope() { let x = \"你好abcdefghijklmnop\"; }",
    )?;
    fs::write(
        root.join("b.rs"),
        "fn other() { let x = \"abcde--fgh--ijk--lmnop\"; }",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    for query in ["ppChatSco", "\"bcdefghijklmn\""] {
        let result = index.search(query, 12, false, &[])?;
        assert_eq!(result.hits.len(), 1);
        assert_eq!(result.hits[0].location.name, "AppChatScope");
    }
    fs::remove_file(root.join("a.rs"))?;
    index.refresh()?;
    assert!(index.search("ppChatSco", 12, false, &[])?.hits.is_empty());
    Ok(())
}

#[test]
fn bilingual_search_pins_the_original_and_rechecks_visibility() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("a.rs"), "fn primary() {}")?;
    fs::write(root.join("b.rs"), "fn translated() {}")?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let pair = || -> Result<_> {
        Ok((
            index.search("primary", 12, false, &[])?,
            index.search("translated", 12, false, &[])?,
        ))
    };
    let (first, english) = pair()?;
    let result = index.bilingual(first, english, 12)?;
    assert_eq!(result.hits[0].location.name, "primary");
    assert_eq!(result.hits[1].location.name, "translated");
    let primary = || index.search("primary", 12, false, &[]);
    for text in ["translated", "primary"] {
        let combined = index.expand_bilingual(primary()?, text, 12)?;
        let independent = index.bilingual(primary()?, index.search(text, 12, false, &[])?, 12)?;
        assert_eq!(
            serde_json::to_value(combined)?,
            serde_json::to_value(independent)?
        );
    }
    let original = primary()?;
    let (first, english) = pair()?;
    fs::write(root.join(".gitignore"), "a.rs\n")?;
    assert!(index.expand_bilingual(original, "translated", 12).is_err());
    assert!(index.bilingual(first, english, 12).is_err());
    fs::remove_file(root.join(".gitignore"))?;
    let (first, english) = pair()?;
    fs::write(root.join("b.rs"), "fn changed() {}")?;
    assert!(index.bilingual(first, english, 12).is_err());
    Ok(())
}

#[cfg(feature = "local-model")]
#[test]
fn gar_uses_verified_edges_and_rejects_a_changed_snapshot() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("src.rs");
    fs::write(
        &file,
        "fn entry() { leaf(); other(); }\nfn leaf() {}\nfn other() {}\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    let mut hits = index.search("entry", 1, false, &[])?;
    assert_eq!(hits.hits.len(), 1);
    let next = index.frontier(&mut hits, &[0, 0], 1)?;
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].expanded_from.as_ref().unwrap().direction, "callee");
    assert_eq!(next[0].expanded_from.as_ref().unwrap().call_line, 1);
    assert!(next[0].location.call_line.is_none());
    assert!(next[0].callers.iter().any(|h| h.name == "entry"));
    let both = index.frontier(&mut hits, &[0, 0], 6)?;
    assert_eq!(both.len(), 2);
    hits.hits.extend(both);
    assert!(index.frontier(&mut hits, &[0], 6)?.is_empty());
    index.recheck_results(&hits)?;
    fs::write(file, "fn entry() {}")?;
    assert!(index.recheck_results(&hits).is_err());
    hits.hits.truncate(1);
    assert!(index.frontier(&mut hits, &[0], 6).is_err());
    Ok(())
}

#[test]
fn repeated_calls_on_one_line_keep_distinct_graph_sites() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("calls.rs"),
        "fn start() { run(); run();\n run(); }\nfn run() {}\nfn entry() { start(); }\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    assert_eq!(
        db.connection().query_row(
            "SELECT count(*) FROM code_call WHERE name='run' AND line=1",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    for (name, direction) in [("run", "in"), ("start", "out")] {
        let graph = index.graph_neighbors(name, None, "CALLS", direction, 2)?;
        let first = &graph.neighbors[0];
        let coords = first
            .call_sites
            .iter()
            .map(|s| (s.line, s.col))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(coords.len(), 3);
        assert_eq!(coords.iter().filter(|s| s.0 == 1).count(), 2);
        assert_eq!(graph.neighbors.len(), if direction == "in" { 2 } else { 1 });
        if direction == "in" {
            assert_eq!(graph.neighbors[1].via_id.as_ref(), Some(&first.symbol.id));
            assert!(
                serde_json::to_value(&graph.neighbors[1])?
                    .get("call_sites")
                    .is_none()
            );
        }
        let results = index.search(name, 8, false, &[])?;
        let hit = results
            .hits
            .iter()
            .find(|h| h.location.name == name)
            .unwrap();
        let adjacent = if direction == "in" {
            &hit.callers
        } else {
            &hit.callees
        };
        assert_eq!(adjacent.len(), 1);
        let link = &adjacent[0];
        assert_eq!(link.call_line, Some(link.call_sites[0].line));
        assert_eq!(
            link.call_sites
                .iter()
                .map(|s| (s.line, s.col))
                .collect::<std::collections::BTreeSet<_>>(),
            coords
        );
    }
    Ok(())
}

#[test]
fn cold_identifier_preview_is_bounded_redacted_and_not_a_graph_hit() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("item.rs"),
        "pub struct Record {\n pub app: String,\n pub panel: String,\n // ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n}\nfn unrelated() {}",
    )?;
    git(&root, &["add", "item.rs"]);
    let center = Center::open(":memory:", &root)?;
    let result = center
        .engine()
        .code_index()
        .search("Record", 1, true, &[])?;
    let hit = &result.hits[0];
    assert!(result.literal_only);
    assert_eq!((hit.snippet_start, hit.snippet_end), (1, 5));
    assert!(hit.snippet.contains("pub panel"));
    assert!(!hit.snippet.contains("ghp_") && !hit.snippet.contains("unrelated"));
    Ok(())
}

#[test]
fn edit_relinks_unchanged_callers_aliases_and_ambiguous_names() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("other.ts"), "export function task() {}")?;
    fs::write(
        root.join("caller.ts"),
        "import { actual as alias } from './service'; function run() { alias(); task(); }",
    )?;
    let file = root.join("service.ts");
    fs::write(&file, "export function actual() {}")?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    assert_eq!(index.refresh()?.linked_calls, 2);
    for (src, count) in [
        ("export function task() {}", 0),
        ("export function actual() { task(); }", 3),
        ("export function actual() { missing(); }", 2),
    ] {
        fs::write(&file, src)?;
        let changed = index.refresh()?;
        assert_eq!((changed.updated, changed.linked_calls), (1, count));
        let hit = index.search("run", 1, false, &[])?.hits.remove(0);
        assert_eq!(hit.callees.len(), if count == 0 { 0 } else { 2 });
    }
    Ok(())
}

#[test]
fn go_definitions_calls_and_module_scope_follow_working_bytes() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir(root.join("plan"))?;
    fs::write(root.join("go.mod"), "module example.org/demo\n")?;
    fs::write(
        root.join("main.go"),
        r#"package main
import (
    p "example.org/demo/plan"
    "external/other"
)
func Start() { p.Build(); other.Build(); local() }
"#,
    )?;
    fs::write(root.join("local.go"), "package main\nfunc local() {}\n")?;
    fs::write(
        root.join("plan/build.go"),
        "package plan\ntype Plan struct{}\nfunc Build() {}\nfunc (p *Plan) Save() {}\n",
    )?;
    fs::write(root.join("bad.ts"), "export function Build() {}")?;
    git(&root, &["add", "."]);
    let center = Center::open(":memory:", &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    let search = |q| index.search(q, 5, false, &[]);
    assert_eq!(search("Start")?.hits[0].location.path, "main.go");
    assert_eq!(index.refresh()?.linked_calls, 2);
    assert_eq!(
        index.dependencies("main.go")?.imports[0].target,
        "plan/build.go"
    );
    let caller = &search("Start")?.hits[0];
    assert_eq!(caller.callees.len(), 2);
    assert!(caller.callees.iter().any(|l| l.path == "plan/build.go"
        && l.start == 3
        && l.resolution.as_deref() == Some("go_import")));
    assert_eq!(search("Plan::Save")?.hits[0].location.start, 4);
    fs::write(root.join("go.mod"), "module unrelated.org/demo\n")?;
    assert_eq!(search("Start")?.hits[0].callees.len(), 1);
    assert!(index.dependencies("main.go")?.imports.is_empty());
    assert_eq!(index.refresh()?.linked_calls, 1);
    Ok(())
}

#[test]
fn tracked_documents_have_no_symbols_and_recheck_digest_and_visibility() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("intro.md"),
        "# 入门\n纸张索引说明\napi_key=private_marker\n",
    )?;
    fs::write(
        root.join("data.sql"),
        "-- example\nCREATE TABLE invoice_rows (id INT);\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let report = index.refresh()?;
    assert!(report.symbols >= 1, "{report:?}");
    let find = |q| index.search(q, 3, false, &[]);
    assert_eq!(find("索引说明")?.hits[0].location.start, 2);
    let doc = &find("纸张索引")?.hits[0];
    assert_eq!(
        (doc.location.kind.as_str(), doc.location.start),
        ("text", 2)
    );
    assert_eq!(find("intro.md")?.hits[0].location.path, "intro.md");
    assert!(find("private_marker")?.hits.is_empty());
    assert_eq!(find("invoice_rows")?.hits[0].location.path, "data.sql");
    fs::write(root.join("intro.md"), "NewGuideName")?;
    assert!(find("纸张索引")?.hits.is_empty());
    fs::write(root.join(".gitignore"), "data.sql\n")?;
    assert!(find("invoice_rows")?.hits.is_empty());
    assert_eq!(index.refresh()?.removed, 1);
    assert_eq!(find("NewGuideName")?.hits.len(), 1);
    assert_eq!(
        db.connection()
            .query_row("SELECT count(*) FROM code_text", [], |r| r.get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[test]
fn mixed_query_finds_folded_identifiers_but_respects_live_visibility() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("event.rs"), "fn PublishNotice() {}")?;
    fs::write(
        root.join("publishnotice.go"),
        "package notice\nfunc Other() {}",
    )?;
    fs::write(root.join("Cargo.toml"), "# ManifestOnlyMarker\n")?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    assert!(
        index
            .search("ManifestOnlyMarker", 4, false, &[])?
            .hits
            .is_empty()
    );
    index.refresh()?;
    let lookup = || index.search("谁调用 publishnotice", 4, false, &[]);
    let result = lookup()?;
    assert_eq!(result.hits[0].location.name, "PublishNotice");
    assert!(
        result
            .hits
            .iter()
            .any(|hit| hit.location.name == "PublishNotice"
                && hit.identifier.as_deref() == Some("publishnotice"))
    );
    fs::write(root.join(".gitignore"), "event.rs\n")?;
    assert!(lookup()?.hits.iter().all(|h| h.location.path != "event.rs"));
    Ok(())
}

#[test]
fn prose_prefers_the_requested_language_across_duplicate_definitions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("bridge.rs"), "fn ParseEnvelope() {}")?;
    fs::write(
        root.join("bridge.go"),
        "package bridge\nfunc ParseEnvelope() {}",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    for (lang, ext) in [("Rust", "rs"), ("Go", "go")] {
        let results = index.search(&format!("{lang} 中如何实现 ParseEnvelope"), 5, false, &[])?;
        assert_eq!(results.hits[0].location.path, format!("bridge.{ext}"));
        assert!(
            results
                .hits
                .iter()
                .any(|h| h.location.path != results.hits[0].location.path)
        );
    }
    Ok(())
}

#[test]
fn translated_limits_prefer_the_passage_with_matching_context() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("parser.go"),
        "package parser\nconst ArchiveSize = 8 * 1024 * 1024\n",
    )?;
    fs::write(
        root.join("transport.ts"),
        "function send() { if (packet.length > 8 * 1024 * 1024) flushBuffer(); }",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    index.refresh()?;
    for size in ["8MB", "8 MB", "8 MiB"] {
        let q = format!("Which packet buffer is limited to {size}?");
        assert_eq!(
            index.search(&q, 3, false, &[])?.hits[0].location.name,
            "send"
        );
    }
    Ok(())
}

#[test]
fn watched_edits_recheck_replacements_and_fold_only_live_directories() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::create_dir_all(root.join("src/a"))?;
    let source = root.join("src/a/lib.rs");
    fs::write(&source, "fn before() {}")?;
    fs::write(root.join("src/other.rs"), "fn sibling() {}")?;
    fs::write(root.join("Cargo.toml"), "[package]\nname='one'\n")?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let mut checks = memora::code::FileChecks::default();
    let scan = || TrackedTree::read(db.project());
    let initial = scan()?;
    assert_eq!(
        index
            .refresh_watched(&initial, Some(&mut checks), |_, _| Ok(()))?
            .updated,
        3
    );
    let original = fs::metadata(&source)?.modified()?;
    let tmpfile = root.join("replacement");
    fs::write(&tmpfile, "fn afterx() {}")?;
    fs::File::options()
        .write(true)
        .open(&tmpfile)?
        .set_modified(original)?;
    fs::rename(&tmpfile, &source)?;
    let next = scan()?;
    #[cfg(unix)]
    assert!(initial != next);
    let cancelled = index.refresh_watched(&next, Some(&mut checks), |done, total| {
        ensure!(done < total, "cancel before commit");
        Ok(())
    });
    assert!(cancelled.is_err());
    let report = index.refresh_watched(&next, Some(&mut checks), |_, _| Ok(()))?;
    assert_eq!((report.updated, report.reused), (1, 2));
    assert_eq!(
        index.search("afterx", 1, false, &[])?.hits[0].location.name,
        "afterx"
    );
    fs::write(&source, "// no declarations")?;
    let empty = scan()?;
    let report = index.refresh_watched(&empty, Some(&mut checks), |_, _| Ok(()))?;
    assert_eq!(report.modules, 2);
    let summary = || -> Result<Vec<(String, String)>> {
        let mut stmt = db
            .connection()
            .prepare("SELECT path,summary FROM code_module ORDER BY path")?;
        Ok(stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    };
    let incremental = summary()?;
    assert!(
        incremental
            .iter()
            .all(|(_, s)| s.contains("sibling") && !s.contains("afterx"))
    );
    fs::write(root.join("Cargo.toml"), "[package]\nname='renamed'\n")?;
    let manifest = scan()?;
    assert!(empty != manifest);
    assert_eq!(
        index
            .refresh_watched(&manifest, Some(&mut checks), |_, _| Ok(()))?
            .updated,
        1
    );
    assert_eq!(incremental, summary()?);
    fs::write(root.join(".gitignore"), "src/other.rs\n")?;
    let removed = index.refresh_watched(&scan()?, Some(&mut checks), |_, _| Ok(()))?;
    assert_eq!((removed.removed, removed.modules), (1, 0));
    Ok(())
}

#[test]
fn calls_in_overloads_stay_with_their_own_definition() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("overload.cpp"),
        "void save() {}\nvoid write(int x) { save(); save(); }\nvoid write(double y) { save(); }\n",
    )?;
    git(&root, &["add", "."]);
    let db = Center::open(":memory:", &root)?;
    let engine = db.engine();
    let index = engine.code_index();
    let graph = index.graph_neighbors("save", None, "CALLS", "in", 1)?;
    assert_eq!(graph.neighbors.len(), 2);
    assert_ne!(graph.neighbors[0].symbol.id, graph.neighbors[1].symbol.id);
    for edge in graph.neighbors {
        assert_eq!(
            edge.call_sites.len(),
            if edge.symbol.start == 2 { 2 } else { 1 }
        );
        assert!(edge.call_sites.iter().all(|s| s.line == edge.symbol.start));
    }
    Ok(())
}

#[cfg(all(feature = "maxscore", feature = "cli"))]
#[test]
fn cli_maxscore_uses_current_shards_or_falls_back_on_a_plain_refresh() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("repo");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("src.rs"), "fn lighthouse() -> usize { 1 }")?;
    git(&root, &["add", "src.rs"]);
    let run = |args: &[&str]| -> Result<_> {
        let out = Command::new(env!("CARGO_BIN_EXE_memora"))
            .arg("--project")
            .arg(&root)
            .arg("--db")
            .arg(tmp.path().join("index.db"))
            .arg("--home")
            .arg(tmp.path().join("home"))
            .env("MEMORA_INDEX_PROFILE", "1")
            .args(args)
            .output()?;
        let trace = String::from_utf8(out.stderr)?;
        ensure!(out.status.success(), "{trace}");
        Ok((out.stdout, trace))
    };
    let search = |maxscore: bool| -> Result<_> {
        let mut command = Command::new(env!("CARGO_BIN_EXE_memora"));
        command
            .arg("--project")
            .arg(&root)
            .arg("--db")
            .arg(tmp.path().join("index.db"))
            .arg("--home")
            .arg(tmp.path().join("home"))
            .env("MEMORA_INDEX_PROFILE", "1");
        if !maxscore {
            command.env("MEMORA_MAXSCORE", "0").arg("--no-maxscore");
        }
        let out = command.args(["code", "lighthouse"]).output()?;
        let trace = String::from_utf8(out.stderr)?;
        ensure!(out.status.success(), "{trace}");
        Ok((out.stdout, trace))
    };
    let check = |route: &str, maxscore: bool| -> Result<_> {
        let (fts, _) = search(false)?;
        let (actual, trace) = search(maxscore)?;
        if maxscore {
            for stage in ["definition", "passage"] {
                ensure!(
                    trace.contains(&format!("\tlexical.{stage}\t{route}\t")),
                    "{trace}"
                );
            }
        }
        assert_eq!(fts, actual);
        Ok(fts)
    };
    run(&["code-index"])?;
    let before = check("maxscore", true)?;
    fs::write(root.join("src.rs"), "fn lighthouse() -> usize { 2 }")?;
    run(&["code-index"])?;
    let changed = check("maxscore", true)?;
    assert_ne!(before, changed);
    let (fts, trace) = search(false)?;
    for stage in ["definition", "passage"] {
        ensure!(
            !trace.contains(&format!("\tlexical.{stage}\tmaxscore\t")),
            "{trace}"
        );
    }
    assert_eq!(fts, changed);
    Ok(())
}

#[cfg(feature = "web")]
#[test]
fn task_encodes_original_only_and_recovers_offline_with_dictionary() -> Result<()> {
    use memora::code::NavigationSession;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(root.join("cache.rs"), "fn evict_cache() { remove(); }")?;
    git(&root, &["add", "cache.rs"]);
    let center = Center::open(":memory:", &root)?;
    let engine = center.engine();
    let index = engine.code_index();
    index.refresh()?;
    index.bind_worktree(&TrackedTree::read(center.project())?, &[7; 32], || Ok(()))?;
    let mut queue = index.automatic_queue(&[], &[])?;
    while let Some(batch) = queue.take(false, 32, 3000)? {
        let vectors = encode(&batch.texts())?;
        queue.commit(batch, vectors)?;
    }
    let nav = NavigationSession::default();
    let seen = std::sync::Mutex::new(Vec::new());
    let encoder = |_: u16, text: &str| {
        seen.lock().unwrap().push(text.to_owned());
        Ok(encode(&[text])?.remove(0))
    };
    let lookup = |semantic| {
        nav.task_plan(
            engine.code_index().with_query_encoder(&encoder),
            "缓存如何淘汰",
            semantic,
            None,
        )
    };
    assert!(
        lookup(false)?
            .symbols
            .iter()
            .any(|s| s.ends_with("evict_cache"))
    );
    assert!(seen.lock().unwrap().is_empty());
    assert!(!lookup(true)?.files.is_empty());
    let queries = seen.lock().unwrap();
    assert!(queries.iter().any(|s| s.contains("缓存")), "{queries:?}");
    // Dictionary glosses use lexical recall. Only the original query should
    // reach the multilingual encoder, even when the lexical branch succeeds.
    assert_eq!(queries.len(), 1, "{queries:?}");
    assert!(queries[0].ends_with("缓存如何淘汰"), "{queries:?}");
    let offline = engine
        .code_index()
        .with_query_encoder(&|_, _| anyhow::bail!("offline"));
    assert!(
        nav.task_plan(offline, "缓存如何淘汰", true, None)?
            .files
            .contains(&"cache.rs".to_owned())
    );
    Ok(())
}
