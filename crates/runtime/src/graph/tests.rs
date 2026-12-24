use super::*;
use anyhow::ensure;
use memora_memory::{Kind, MemoryStore, Proposal, Review};
use memora_storage::apply_sql;
use std::collections::BTreeSet;
use std::process::Command;

fn setup() -> (tempfile::TempDir, MemoryStore) {
    let dir = tempfile::tempdir().unwrap();
    let store = MemoryStore::open(dir.path().join("graph.sqlite3"), dir.path()).unwrap();
    ensure_schema(store.connection()).unwrap();
    memora_knowledge::ensure_schema(store.connection()).unwrap();
    memora_handoff::CheckpointStore::ensure_schema(store.connection()).unwrap();
    (dir, store)
}

#[test]
fn schema_is_idempotent() {
    let (_dir, store) = setup();
    ensure_schema(store.connection()).unwrap();
    ensure_schema(store.connection()).unwrap();
    assert!(table_exists(store.connection(), "graph_edge").unwrap());
}

#[test]
fn bulk_code_projection_preserves_collisions_legacy_keys_and_document_aliases() -> Result<()> {
    let db = Connection::open_in_memory()?;
    ensure_schema(&db)?;
    db.execute_batch(
        "
    CREATE TABLE code_file(id INTEGER PRIMARY KEY,project TEXT,path TEXT);
    CREATE TABLE code_symbol(file INTEGER,name TEXT,qualified TEXT,stable_id TEXT);
    INSERT INTO code_file VALUES(1,'p','a.md'),(2,'p','b.rs'),(3,'other','c.rs');
    INSERT INTO code_symbol VALUES(1,'old','a::old','shared'),(2,'new','b::new','shared'),
      (2,'legacy','b::legacy',''),(3,'other','foreign','shared');",
    )?;
    project_code(&db, "p", 5)?;
    let rows = db
        .prepare("SELECT kind,key,label FROM graph_node ORDER BY kind,key")?
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert_eq!(
        rows,
        [
            ("code_symbol", "b.rs#b::legacy", "b::legacy"),
            ("code_symbol", "shared", "b::new"),
            ("doc", "a.md", "a.md"),
            ("file", "a.md", "a.md"),
            ("file", "b.rs", "b.rs")
        ]
        .map(|(k, id, s)| (k.to_owned(), id.to_owned(), s.to_owned()))
    );
    let edges=db.query_row("SELECT count(*) FROM graph_edge WHERE project='p' AND src_key='shared' AND kind='DEFINED_IN' AND created_at=5",[],|r|r.get::<_,i64>(0))?;
    assert_eq!(edges, 2);
    Ok(())
}

#[test]
fn backfill_is_idempotent_and_traverses_two_hops() -> Result<()> {
    let (dir, mut store) = setup();
    apply_sql(
        store.connection(),
        "CREATE TABLE IF NOT EXISTS code_file(
           id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
           UNIQUE(project,path));
         CREATE TABLE IF NOT EXISTS code_symbol(
           id INTEGER PRIMARY KEY, file INTEGER NOT NULL, name TEXT NOT NULL, qualified TEXT NOT NULL,
           kind TEXT NOT NULL, first_line INTEGER NOT NULL, last_line INTEGER NOT NULL,
           snippet TEXT NOT NULL, calls TEXT NOT NULL, stable_id TEXT NOT NULL DEFAULT '');",
    )?;
    let project = store.project().to_string();
    store.connection().execute(
        "INSERT INTO code_file(project,path,digest) VALUES(?1,'src/retry.rs','d')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
         VALUES(1,'retry','retry','function',1,1,'fn retry(){}','[]','compound-v1:retry')",
        [],
    )?;
    let decision = store.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: "Retry with jitter".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        1,
    )?;
    store.review(decision, Review::Approve, "local", 2)?;
    store.bind_locus(
        decision,
        &memora_memory::CodeLocus {
            path: "src/retry.rs".into(),
            stable_id: "compound-v1:retry".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    let memory = store.propose(
        "local",
        Proposal {
            kind: Kind::Procedural,
            content: "Call retry from the worker".into(),
            topic: None,
            valid_until: None,
            replaces: None,
        },
        3,
    )?;
    store.review(memory, Review::Approve, "local", 4)?;
    store.bind_locus(
        memory,
        &memora_memory::CodeLocus {
            path: "src/retry.rs".into(),
            stable_id: "compound-v1:retry".into(),
            symbol_name: "retry".into(),
            ..Default::default()
        },
    )?;
    store.connection().execute(
        "INSERT INTO work_checkpoint(id,project,intent,review_status,created_at,updated_at,source)
         VALUES('cp1',?1,'retry helper','proposed',5,5,'native')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO work_checkpoint_slice(checkpoint_id,project,session_id)
         VALUES('cp1',?1,'sess-1')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO work_checkpoint_change(checkpoint_id,project,path,symbol_name,stable_id)
         VALUES('cp1',?1,'src/retry.rs','retry','compound-v1:retry')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO work_checkpoint_change(checkpoint_id,project,path)
         VALUES('cp1',?1,'src/worker.rs')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO work_checkpoint_commit(checkpoint_id,project,commit_sha,confidence,review_status)
         VALUES('cp1',?1,'abc123','explicit','proposed')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO work_checkpoint_pr(checkpoint_id,project,provider,pr_number,confidence,review_status)
         VALUES('cp1',?1,'github',7,'explicit','proposed')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO knowledge_node(
           id,project,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
           review_state,origin,digest,source_digest,memory_id,symbol_id,path,present,updated_at)
         VALUES('kn1',?1,'concept','Retry policy','Retry with jitter','[]','doc:docs/retry.md:1',
                'Retry','scope','descriptive',0.8,'approved','explicit_declaration','d','d',
                ?2,'compound-v1:retry','docs/retry.md',1,6)",
        params![project, decision],
    )?;
    store.connection().execute(
        "INSERT INTO knowledge_node(
           id,project,kind,name,summary,aliases,source,evidence,scope,modality,confidence,
           review_state,origin,digest,source_digest,present,updated_at)
         VALUES('kn2',?1,'rule','Backoff','Use jitter','[]','doc:docs/retry.md:8',
                'Backoff','scope','descriptive',0.8,'approved','explicit_declaration','d','d',1,6)",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO knowledge_relation(
           id,project,kind,from_id,to_id,source,evidence,scope,modality,confidence,
           review_state,origin,digest,source_digest,present,updated_at)
         VALUES('kr1',?1,'uses_concept','kn2','kn1','doc:docs/retry.md:8','uses','scope',
                'descriptive',0.7,'approved','explicit_declaration','d','d',1,6)",
        [&project],
    )?;

    let first = backfill(store.connection(), &project, dir.path(), 10)?;
    let second = backfill(store.connection(), &project, dir.path(), 11)?;
    assert_eq!(first.nodes, second.nodes);
    assert_eq!(first.edges, second.edges);

    let two = traverse(
        store.connection(),
        &project,
        dir.path(),
        &TraverseRequest {
            stable_id: Some("compound-v1:retry".into()),
            depth: Some(2),
            ..Default::default()
        },
        12,
    )?;
    let kinds: BTreeSet<_> = two.nodes.iter().map(|node| node.kind.as_str()).collect();
    for kind in [
        "decision",
        "memory",
        "checkpoint",
        "session",
        "commit",
        "pr",
        "file",
        "knowledge_node",
    ] {
        assert!(kinds.contains(kind), "missing {kind} in {:?}", two.nodes);
    }
    assert!(two.edges.iter().any(|edge| edge.kind == "ANCHORED_TO"));
    assert!(two.paths.iter().any(|path| path.nodes.len() == 3));

    let three = traverse(
        store.connection(),
        &project,
        dir.path(),
        &TraverseRequest {
            path: Some("src/retry.rs".into()),
            name: Some("retry".into()),
            depth: Some(3),
            ..Default::default()
        },
        13,
    )?;
    assert!(
        three
            .nodes
            .iter()
            .any(|node| node.kind == "doc" && node.key == "docs/retry.md")
    );
    let named = traverse(
        store.connection(),
        &project,
        dir.path(),
        &TraverseRequest {
            kind: Some("code_symbol".into()),
            key: Some("compound-v1:retry".into()),
            depth: Some(9),
            limit: Some(3),
            node_kinds: vec!["decision".into(), "checkpoint".into()],
            ..Default::default()
        },
        14,
    )?;
    assert_eq!(named.depth, 3);
    assert!(named.nodes.len() <= 3);
    Ok(())
}

#[test]
fn unknown_stable_id_does_not_fall_back_to_another_symbol() -> Result<()> {
    let (dir, store) = setup();
    apply_sql(
        store.connection(),
        "CREATE TABLE IF NOT EXISTS code_file(
           id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
           UNIQUE(project,path));
         CREATE TABLE IF NOT EXISTS code_symbol(
           id INTEGER PRIMARY KEY, file INTEGER NOT NULL, name TEXT NOT NULL, qualified TEXT NOT NULL,
           kind TEXT NOT NULL, first_line INTEGER NOT NULL, last_line INTEGER NOT NULL,
           snippet TEXT NOT NULL, calls TEXT NOT NULL, stable_id TEXT NOT NULL DEFAULT '');",
    )?;
    let project = store.project().to_string();
    store.connection().execute(
        "INSERT INTO code_file(project,path,digest) VALUES(?1,'src/retry.rs','d')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
         VALUES(1,'retry','retry','function',1,1,'fn retry(){}','[]','compound-v1:retry')",
        [],
    )?;
    backfill(store.connection(), &project, dir.path(), 10)?;
    let err = traverse(
        store.connection(),
        &project,
        dir.path(),
        &TraverseRequest {
            stable_id: Some("compound-v1:missing".into()),
            ..Default::default()
        },
        11,
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("unknown code_symbol stable_id compound-v1:missing"),
        "{err}"
    );
    Ok(())
}

#[test]
fn ensure_synced_rebuilds_when_code_index_changes() -> Result<()> {
    let (dir, store) = setup();
    apply_sql(
        store.connection(),
        "CREATE TABLE IF NOT EXISTS code_file(
           id INTEGER PRIMARY KEY, project TEXT NOT NULL, path TEXT NOT NULL, digest TEXT NOT NULL,
           UNIQUE(project,path));
         CREATE TABLE IF NOT EXISTS code_symbol(
           id INTEGER PRIMARY KEY, file INTEGER NOT NULL, name TEXT NOT NULL, qualified TEXT NOT NULL,
           kind TEXT NOT NULL, first_line INTEGER NOT NULL, last_line INTEGER NOT NULL,
           snippet TEXT NOT NULL, calls TEXT NOT NULL, stable_id TEXT NOT NULL DEFAULT '');",
    )?;
    let project = store.project().to_string();
    store.connection().execute(
        "INSERT INTO code_file(project,path,digest) VALUES(?1,'src/retry.rs','d1')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
         VALUES(1,'retry','retry','function',1,1,'fn retry(){}','[]','compound-v1:retry')",
        [],
    )?;
    backfill(store.connection(), &project, dir.path(), 10)?;
    store.connection().execute(
        "UPDATE code_file SET digest='body-edit' WHERE project=? AND path='src/retry.rs'",
        [&project],
    )?;
    assert!(!sync_if_changed(
        store.connection(),
        &project,
        dir.path(),
        11
    )?);
    let synced_at: i64 = store.connection().query_row(
        "SELECT synced_at FROM graph_meta WHERE project=?",
        [&project],
        |row| row.get(0),
    )?;
    assert_eq!(synced_at, 10);

    store.connection().execute(
        "INSERT INTO code_file(project,path,digest) VALUES(?1,'src/fresh.rs','d2')",
        [&project],
    )?;
    store.connection().execute(
        "INSERT INTO code_symbol(file,name,qualified,kind,first_line,last_line,snippet,calls,stable_id)
         VALUES(2,'fresh','fresh','function',1,1,'fn fresh(){}','[]','compound-v1:fresh')",
        [],
    )?;
    ensure_synced(store.connection(), &project, dir.path(), 11)?;
    let found = traverse(
        store.connection(),
        &project,
        dir.path(),
        &TraverseRequest {
            path: Some("src/fresh.rs".into()),
            name: Some("fresh".into()),
            ..Default::default()
        },
        12,
    )?;
    assert_eq!(found.start.key, "compound-v1:fresh");
    Ok(())
}

fn test_git(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args([
            "-c",
            "user.email=graph@example.com",
            "-c",
            "user.name=Graph Test",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .output()?;
    ensure!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[test]
fn graph_sync_tracks_git_pairs_and_checkpoint_links() -> Result<()> {
    let (dir, store) = setup();
    let db = store.connection();
    let project = store.project();
    let git = |args: &[&str]| test_git(dir.path(), args);
    git(&["init", "-q"])?;
    git(&["commit", "--allow-empty", "-qm", "empty"])?;
    db.execute(
        "CREATE TABLE code_file(id INTEGER PRIMARY KEY,project TEXT,path TEXT)",
        [],
    )?;
    db.execute(
        "INSERT INTO code_file(project,path) VALUES(?1,'a.rs'),(?1,'b.rs')",
        [project],
    )?;
    backfill(db, project, dir.path(), 10)?;
    assert!(!sync_if_changed(db, project, dir.path(), 11)?);

    std::fs::write(dir.path().join("a.rs"), "fn a() {}")?;
    std::fs::write(dir.path().join("b.rs"), "fn b() {}")?;
    git(&["add", "a.rs", "b.rs"])?;
    git(&["commit", "-qm", "add both"])?;
    assert!(sync_if_changed(db, project, dir.path(), 12)?);
    assert!(
        db.prepare("SELECT 1 FROM graph_edge WHERE kind='CO_CHANGES_WITH'")?
            .exists([])?
    );
    assert!(!sync_if_changed(db, project, dir.path(), 13)?);

    db.execute(
        "INSERT INTO work_checkpoint(id,project,intent,review_status,created_at,updated_at,source)
         VALUES('cp',?1,'graph','proposed',1,1,'native')",
        [project],
    )?;
    assert!(sync_if_changed(db, project, dir.path(), 14)?);
    db.execute(
        "INSERT INTO work_checkpoint_commit(checkpoint_id,project,commit_sha,confidence,review_status)
         VALUES('cp',?1,'abcd','explicit','proposed')",
        [project],
    )?;
    assert!(sync_if_changed(db, project, dir.path(), 15)?);
    assert!(
        db.prepare("SELECT 1 FROM graph_edge WHERE kind='COMMITTED_IN'")?
            .exists([])?
    );
    Ok(())
}

#[test]
fn graph_sync_caches_cochanges_for_each_worktree_and_path_set() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    let linked = dir.path().join("linked");
    std::fs::create_dir(&repo)?;
    let git = |args: &[&str]| test_git(&repo, args);
    git(&["init", "-q"])?;
    for path in ["a.rs", "b.rs", "c.rs"] {
        std::fs::write(repo.join(path), "initial")?;
        git(&["add", path])?;
        git(&["commit", "-qm", "add one file"])?;
    }
    git(&[
        "worktree",
        "add",
        "--detach",
        linked.to_str().unwrap(),
        "HEAD",
    ])?;
    for path in ["a.rs", "b.rs", "c.rs"] {
        std::fs::write(linked.join(path), "changed")?;
    }
    test_git(&linked, &["commit", "-qam", "change together"])?;
    git(&["pack-refs", "--all"])?;

    let db = Connection::open_in_memory()?;
    ensure_schema(&db)?;
    db.execute("CREATE TABLE code_file(project TEXT,path TEXT)", [])?;
    db.execute(
        "INSERT INTO code_file VALUES('repo','a.rs'),('repo','b.rs'),
                                      ('linked','a.rs'),('linked','b.rs')",
        [],
    )?;
    let root = cochange::read(&db, "repo", &repo, true)?;
    let alternate = cochange::read(&db, "linked", &linked, true)?;
    assert!(root.pairs.is_empty());
    assert_eq!(alternate.pairs, [("a.rs".into(), "b.rs".into())]);
    root.save(&db, "repo")?;
    alternate.save(&db, "linked")?;
    let entries: i64 = db.query_row("SELECT count(*) FROM graph_git_cochange", [], |row| {
        row.get(0)
    })?;
    assert_eq!(entries, 2);
    assert_eq!(
        cochange::read(&db, "linked", &linked, true)?.pairs,
        alternate.pairs
    );

    db.execute(
        "UPDATE code_file SET path='c.rs' WHERE project='linked' AND path='b.rs'",
        [],
    )?;
    assert_eq!(
        cochange::read(&db, "linked", &linked, true)?.pairs,
        [("a.rs".into(), "c.rs".into())]
    );
    Ok(())
}

#[test]
fn graph_sync_tracks_shallow_boundary_without_head_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let repo = dir.path().join("repo");
    let shallow = dir.path().join("shallow");
    std::fs::create_dir(&repo)?;
    let git = |args: &[&str]| test_git(&repo, args);
    git(&["init", "-q"])?;
    for path in ["a.rs", "b.rs", "notes.txt"] {
        std::fs::write(repo.join(path), path)?;
        git(&["add", path])?;
        git(&["commit", "-qm", "add one file"])?;
    }
    git(&[
        "clone",
        "--no-local",
        "--depth",
        "1",
        ".",
        shallow.to_str().unwrap(),
    ])?;
    let shallow_git = |args: &[&str]| test_git(&shallow, args);
    let head = shallow_git(&["rev-parse", "HEAD"])?;

    let store = MemoryStore::open(dir.path().join("graph.db"), &shallow)?;
    let db = store.connection();
    let project = store.project();
    db.execute("CREATE TABLE code_file(project TEXT,path TEXT)", [])?;
    db.execute(
        "INSERT INTO code_file VALUES(?1,'a.rs'),(?1,'b.rs')",
        [project],
    )?;
    backfill(db, project, &shallow, 10)?;
    let has_pair = || -> Result<bool> {
        Ok(db
            .prepare("SELECT 1 FROM graph_edge WHERE kind='CO_CHANGES_WITH'")?
            .exists([])?)
    };
    assert!(has_pair()?);
    assert!(!sync_if_changed(db, project, &shallow, 11)?);

    shallow_git(&["config", "log.showRoot", "false"])?;
    assert!(sync_if_changed(db, project, &shallow, 12)?);
    assert!(!has_pair()?);
    shallow_git(&["config", "log.showRoot", "true"])?;
    assert!(sync_if_changed(db, project, &shallow, 13)?);
    assert!(has_pair()?);

    shallow_git(&["fetch", "--unshallow"])?;
    assert_eq!(shallow_git(&["rev-parse", "HEAD"])?, head);
    assert!(sync_if_changed(db, project, &shallow, 14)?);
    assert!(!has_pair()?);
    assert!(!sync_if_changed(db, project, &shallow, 15)?);
    Ok(())
}

#[test]
fn graph_sync_expires_anchored_memory() -> Result<()> {
    let (dir, mut store) = setup();
    let project = store.project().to_owned();
    let id = store.propose(
        "local",
        Proposal {
            kind: Kind::Decision,
            content: "Use an ephemeral workflow".into(),
            topic: None,
            valid_until: Some(13),
            replaces: None,
        },
        1,
    )?;
    store.review(id, Review::Approve, "local", 2)?;
    store.bind_locus(
        id,
        &memora_memory::CodeLocus {
            path: "workflow.rs".into(),
            ..Default::default()
        },
    )?;
    let db = store.connection();
    backfill(db, &project, dir.path(), 10)?;
    let key = id.to_string();
    assert!(load_node(db, &project, "decision", &key)?.is_some());
    assert!(!sync_if_changed(db, &project, dir.path(), 12)?);
    assert!(sync_if_changed(db, &project, dir.path(), 13)?);
    assert!(load_node(db, &project, "decision", &key)?.is_none());
    Ok(())
}

#[test]
fn checkpoint_cochange_skips_huge_file_sets() -> Result<()> {
    let (dir, store) = setup();
    let project = store.project().to_string();
    store.connection().execute(
        "INSERT INTO work_checkpoint(id,project,intent,review_status,created_at,updated_at,source)
         VALUES('cp-big',?1,'bulk','proposed',5,5,'native')",
        [&project],
    )?;
    for index in 0..60 {
        store.connection().execute(
            "INSERT INTO work_checkpoint_change(checkpoint_id,project,path)
             VALUES('cp-big',?1,?2)",
            params![project, format!("src/f{index}.rs")],
        )?;
    }
    backfill(store.connection(), &project, dir.path(), 10)?;
    let edges: i64 = store.connection().query_row(
        "SELECT count(*) FROM graph_edge WHERE project=? AND kind='CO_CHANGES_WITH'",
        [&project],
        |row| row.get(0),
    )?;
    assert_eq!(edges, 0);
    Ok(())
}
