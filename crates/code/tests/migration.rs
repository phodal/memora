use anyhow::Result;
use std::{fs, path::Path, process::Command};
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
#[test]
fn graph_migrates_and_relinks_without_leaving_old_evidence() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("api.rs"),
        "fn request(){ local(); remote(); } fn local(){}",
    )?;
    fs::write(root.join("other.rs"), "fn remote(){}")?;
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let project = root.to_str().unwrap();
    db.execute_batch("CREATE TABLE code_call(caller INTEGER NOT NULL REFERENCES code_symbol ON DELETE CASCADE,
        name TEXT NOT NULL,receiver TEXT NOT NULL,line INTEGER NOT NULL,
        target INTEGER REFERENCES code_symbol ON DELETE SET NULL,PRIMARY KEY(caller,name,receiver,line));
        CREATE TABLE code_symbol(id INTEGER PRIMARY KEY,file INTEGER NOT NULL REFERENCES code_file ON DELETE CASCADE,
        name TEXT NOT NULL,qualified TEXT NOT NULL,kind TEXT NOT NULL,first_line INTEGER NOT NULL,
        last_line INTEGER NOT NULL,snippet TEXT NOT NULL,calls TEXT NOT NULL);")?;
    db.execute_batch(include_str!("../src/schema.sql"))?;
    db.execute(
        "INSERT INTO code_file VALUES(1,?,'api.rs','v3:old')",
        [project],
    )?;
    db.execute_batch(
        "INSERT INTO code_symbol VALUES(1,1,'old','old','function',1,1,'','[]');
        INSERT INTO code_call VALUES(1,'old','',1,1);",
    )?;
    let index = memora_code::CodeIndex::new(&db, project);
    assert!(index.search("request", 8, false, &[]).is_err());
    assert_eq!(index.refresh()?.updated, 2);
    assert_eq!(index.refresh()?.reused, 2);
    let result = index.search("request", 8, false, &[])?;
    let calls = &result.hits[0].callees;
    assert_eq!(calls[0].resolution.as_deref(), Some("local_scope"));
    assert_eq!(calls[1].resolution.as_deref(), Some("unique_name"));
    assert!(calls[0].confidence > calls[1].confidence);
    fs::write(root.join("other.rs"), "fn removed(){}")?;
    assert_eq!(index.refresh()?.reused, 1);
    assert!(db.prepare("SELECT 1 FROM code_call WHERE name='remote' AND target IS NULL AND resolution IS NULL AND confidence IS NULL")?.exists([])?);
    Ok(())
}

#[test]
fn behavior_is_scoped_to_the_function_and_follows_refresh() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    let file = root.join("access.ts");
    let original = "function check(user: User) {
        function nested() { if (user.suspended) throw new Denied('private'); }
        if (user.expired) throw new Expired('private');
        save(user);
    }";
    fs::write(&file, original)?;
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let index = memora_code::CodeIndex::new(&db, root.to_str().unwrap());
    let summary = || {
        db.query_row(
            "SELECT summary FROM code_symbol JOIN code_behavior ON symbol=id WHERE name='check'",
            [],
            |r| r.get::<_, String>(0),
        )
    };
    index.refresh()?;
    let initial = summary()?;
    db.execute("DELETE FROM code_blob_ref", [])?;
    db.execute("DELETE FROM code_behavior", [])?;
    assert_eq!(index.refresh()?.updated, 1);
    assert_eq!(summary()?, initial);
    assert_eq!(index.refresh()?.updated, 0);
    assert!(initial.contains("guard user expired"));
    assert!(initial.contains("throw Expired"));
    assert!(initial.contains("call save"));
    assert!(!initial.contains("suspended") && !initial.contains("private"));
    fs::write(&file, "function check(user: User) { notify(user); }")?;
    index.refresh()?;
    assert!(summary()?.ends_with(" call notify\n"));
    fs::write(&file, original)?;
    index.refresh()?;
    assert_eq!(summary()?, initial);
    Ok(())
}

#[test]
fn compact_fts_after_parser_upgrade_and_on_explicit_request() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    git(&root, &["init", "-q"]);
    for i in 0..40 {
        fs::write(
            root.join(format!("task{i}.rs")),
            format!("fn task_{i}() {{ validate_input(); }}"),
        )?;
    }
    git(&root, &["add", "."]);
    let db = rusqlite::Connection::open_in_memory()?;
    let index = memora_code::CodeIndex::new(&db, root.to_str().unwrap());
    let segments = || {
        db.query_row(
            "SELECT (SELECT count(DISTINCT segid) FROM code_terms_idx),
                (SELECT count(DISTINCT segid) FROM code_passages_idx)",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
    };
    let hits = || -> Result<Vec<_>> {
        Ok(index
            .search("validate input", 12, false, &[])?
            .hits
            .into_iter()
            .map(|hit| (hit.location.path, hit.lexical_rank))
            .collect())
    };
    index.refresh()?;
    assert_eq!(segments()?, (1, 1));
    for i in 0..3 {
        fs::write(
            root.join(format!("task{i}.rs")),
            format!("fn task_{i}() {{ validate_input(); save(); }}"),
        )?;
        assert_eq!(index.refresh()?.updated, 1);
    }
    let fragmented = segments()?;
    assert!(fragmented.0 > 1 && fragmented.1 > 1);
    assert_eq!(index.refresh()?.updated, 0);
    assert_eq!(segments()?, fragmented);
    let expected = hits()?;
    assert!(!expected.is_empty());
    assert_eq!(index.refresh_and_optimize()?.updated, 0);
    assert_eq!(segments()?, (1, 1));
    assert_eq!(hits()?, expected);
    db.execute("UPDATE code_blob SET version=x'00'", [])?;
    assert_eq!(index.refresh()?.updated, 40);
    assert_eq!(segments()?, (1, 1));

    db.execute("UPDATE code_blob SET version=x'02'", [])?;
    let tree = memora_code::TrackedTree::read(root.to_str().unwrap())?;
    let mut checks = memora_code::FileChecks::default();
    assert_eq!(
        index
            .refresh_watched(&tree, Some(&mut checks), |_, _| Ok(()))?
            .updated,
        40
    );
    let watched = segments()?;
    assert!(watched.0 > 1 && watched.1 > 1);
    index.refresh_and_optimize()?;

    // A parser change in one project must not compact a shared database.
    db.execute(
        "INSERT INTO code_file(project,path,digest) VALUES('other','other.rs','v1')",
        [],
    )?;
    db.execute("UPDATE code_blob SET version=x'01'", [])?;
    assert_eq!(index.refresh()?.updated, 40);
    let shared = segments()?;
    assert!(shared.0 > 1 && shared.1 > 1);
    index.refresh_and_optimize()?;
    assert_eq!(segments()?, (1, 1));
    Ok(())
}
