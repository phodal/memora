use anyhow::Result;
use memora_code::{CodeIndex, DriftKind, LocusRef, detect_drift};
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

fn repo(src: &str) -> Result<(tempfile::TempDir, Connection, String)> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("lib.rs"), src)?;
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "dev@example.com"]);
    git(&root, &["config", "user.name", "dev"]);
    git(&root, &["add", "lib.rs"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    let db = Connection::open_in_memory()?;
    let project = root.to_str().unwrap().to_owned();
    CodeIndex::new(&db, &project).refresh()?;
    Ok((tmp, db, project))
}

fn locus(project: &str, db: &Connection, name: &str) -> Result<LocusRef> {
    let row: (String, String, String, String, String) = db.query_row(
        "SELECT f.path,s.stable_id,s.qualified,s.body_hash,s.signature
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND (s.name=? OR s.qualified=?) LIMIT 1",
        rusqlite::params![project, name, name],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let digest: String = db.query_row(
        "SELECT digest FROM code_file WHERE project=? AND path=?",
        rusqlite::params![project, row.0],
        |r| r.get(0),
    )?;
    Ok(LocusRef {
        path: row.0,
        stable_id: row.1,
        symbol_name: row.2,
        body_hash: row.3,
        file_digest: digest,
        signature: row.4,
    })
}

#[test]
fn drift_states_are_distinguished() -> Result<()> {
    let (tmp, db, project) = repo("fn keep() {\n    1;\n}\nfn travel() {\n    2;\n}\n")?;
    let current = locus(&project, &db, "keep")?;
    assert_eq!(
        detect_drift(&db, &project, &current)?.kind,
        DriftKind::Current
    );
    let nameless = LocusRef {
        path: current.path.clone(),
        stable_id: String::new(),
        symbol_name: "keep".into(),
        body_hash: String::new(),
        file_digest: String::new(),
        signature: String::new(),
    };
    assert_eq!(
        detect_drift(&db, &project, &nameless)?.kind,
        DriftKind::Current
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep() {\n    1; // still keep\n}\nfn travel() {\n    2;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &current)?.kind,
        DriftKind::Current,
        "comment-only edits must not stale a symbol locus"
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep() {\n    1;\n}\n\nfn travel() {\n    2;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &current)?.kind,
        DriftKind::Current,
        "whitespace-only edits must not stale a symbol locus"
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep() {\n    1;\n}\nfn travel() {\n    3;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &current)?.kind,
        DriftKind::Current,
        "unrelated function edits must not stale a symbol locus"
    );

    let body = locus(&project, &db, "travel")?;
    let mut stale_body = body.clone();
    stale_body.body_hash = "old-body".into();
    assert_eq!(
        detect_drift(&db, &project, &stale_body)?.kind,
        DriftKind::BodyChanged
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep(x: i32) {\n    x;\n}\nfn travel() {\n    3;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    let mut stale_sig = locus(&project, &db, "keep")?;
    stale_sig.signature = "fn keep()".into();
    assert_eq!(
        detect_drift(&db, &project, &stale_sig)?.kind,
        DriftKind::SignatureChanged
    );

    let before_rename = locus(&project, &db, "travel")?;
    fs::write(
        tmp.path().join("lib.rs"),
        "fn keep(x: i32) {\n    x;\n}\nfn journey() {\n    3;\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    let renamed = detect_drift(&db, &project, &before_rename)?;
    assert_eq!(renamed.kind, DriftKind::SymbolRenamed, "{renamed:?}");

    fs::write(tmp.path().join("lib.rs"), "fn keep(x: i32) {\n    x;\n}\n")?;
    fs::write(tmp.path().join("other.rs"), "fn journey() {\n    3;\n}\n")?;
    git(tmp.path(), &["add", "other.rs"]);
    CodeIndex::new(&db, &project).refresh()?;
    let mut moved = before_rename.clone();
    moved.symbol_name = "journey".into();
    moved.body_hash = locus(&project, &db, "journey")?.body_hash;
    let moved_hint = detect_drift(&db, &project, &moved)?;
    assert_eq!(moved_hint.kind, DriftKind::SymbolMoved, "{moved_hint:?}");

    fs::write(tmp.path().join("blob.rs"), [0xff, 0xfe, b'\n'])?;
    git(tmp.path(), &["add", "blob.rs"]);
    let binary = detect_drift(
        &db,
        &project,
        &LocusRef {
            path: "blob.rs".into(),
            stable_id: String::new(),
            symbol_name: String::new(),
            body_hash: String::new(),
            file_digest: String::new(),
            signature: String::new(),
        },
    )?;
    assert_ne!(binary.kind, DriftKind::FileMissing, "{binary:?}");

    fs::remove_file(tmp.path().join("lib.rs"))?;
    git(tmp.path(), &["add", "-A"]);
    CodeIndex::new(&db, &project).refresh()?;
    let missing = detect_drift(&db, &project, &current)?;
    assert_eq!(missing.kind, DriftKind::FileMissing);

    let deleted = detect_drift(
        &db,
        &project,
        &LocusRef {
            path: "other.rs".into(),
            stable_id: "compound-v1:other.rs:function:gone".into(),
            symbol_name: "gone".into(),
            body_hash: "nope".into(),
            file_digest: String::new(),
            signature: String::new(),
        },
    )?;
    assert_eq!(deleted.kind, DriftKind::SymbolDeleted);
    Ok(())
}

/// Pre-PR `main` hashed the raw symbol text after masking the declared name
/// and recursive call targets with U+001E. These fixtures declare the name
/// once and do not recurse, so masking the first occurrence is the full
/// `main` formula.
fn main_legacy_hash(symbol_src: &str, name: &str) -> String {
    let masked = symbol_src.replacen(name, "\u{1e}", 1);
    blake3::hash(masked.as_bytes()).to_hex().to_string()
}

fn language_repo(file: &str, src: &str) -> Result<(tempfile::TempDir, Connection, String)> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join(file), src)?;
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "dev@example.com"]);
    git(&root, &["config", "user.name", "dev"]);
    git(&root, &["add", file]);
    git(&root, &["commit", "-q", "-m", "init"]);
    let db = Connection::open_in_memory()?;
    let project = root.to_str().unwrap().to_owned();
    CodeIndex::new(&db, &project).refresh()?;
    Ok((tmp, db, project))
}

fn assert_legacy_hash_survives_refresh(
    file: &str,
    src: &str,
    symbol_src: &str,
    name: &str,
    changed: &str,
) -> Result<()> {
    let (tmp, db, project) = language_repo(file, src)?;
    let mut stored = locus(&project, &db, name)?;
    stored.body_hash = main_legacy_hash(symbol_src, name);
    assert!(
        !stored.body_hash.starts_with("ast1:"),
        "{}",
        stored.body_hash
    );
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::Current,
        "{file} legacy hash should stay current after refresh"
    );
    fs::write(tmp.path().join(file), changed)?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::BodyChanged,
        "{file} body edit should stale the legacy hash"
    );
    Ok(())
}

#[test]
fn legacy_raw_body_hash_stays_current_until_the_symbol_changes() -> Result<()> {
    assert_legacy_hash_survives_refresh(
        "lib.rs",
        "fn keep() {\n    1;\n}\n",
        "fn keep() {\n    1;\n}",
        "keep",
        "fn keep() {\n    2;\n}\n",
    )?;
    assert_legacy_hash_survives_refresh(
        "lib.rs",
        "fn keep() { 1; }\n",
        "fn keep() { 1; }",
        "keep",
        "fn keep() { 2; }\n",
    )?;
    assert_legacy_hash_survives_refresh(
        "app.py",
        "def keep():\n    return 1\n",
        "def keep():\n    return 1",
        "keep",
        "def keep():\n    return 2\n",
    )?;
    assert_legacy_hash_survives_refresh(
        "app.js",
        "function keep() {\n  return 1;\n}\n",
        "function keep() {\n  return 1;\n}",
        "keep",
        "function keep() {\n  return 2;\n}\n",
    )?;
    assert_legacy_hash_survives_refresh(
        "app.ts",
        "function keep(): number {\n  return 1;\n}\n",
        "function keep(): number {\n  return 1;\n}",
        "keep",
        "function keep(): number {\n  return 2;\n}\n",
    )?;
    assert_legacy_hash_survives_refresh(
        "app.go",
        "package lib\n\nfunc keep() {\n\treturn\n}\n",
        "func keep() {\n\treturn\n}",
        "keep",
        "package lib\n\nfunc keep() {\n\treturn 1\n}\n",
    )?;
    Ok(())
}

#[test]
fn python_block_move_changes_the_normalized_hash() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("app.py"),
        "def keep(x):\n    return 2\n    if x:\n        pass\n",
    )?;
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "dev@example.com"]);
    git(&root, &["config", "user.name", "dev"]);
    git(&root, &["add", "app.py"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    let db = Connection::open_in_memory()?;
    let project = root.to_str().unwrap().to_owned();
    CodeIndex::new(&db, &project).refresh()?;
    let stored = locus(&project, &db, "keep")?;
    fs::write(
        root.join("app.py"),
        "def keep(x):\n    if x:\n        return 2\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::BodyChanged
    );
    Ok(())
}

#[test]
fn deleting_the_last_symbol_is_stale_not_unverifiable() -> Result<()> {
    let (tmp, db, project) = repo("fn keep() {\n    1;\n}\n")?;
    let stored = locus(&project, &db, "keep")?;
    fs::write(tmp.path().join("lib.rs"), "// gone\n")?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::SymbolDeleted
    );
    Ok(())
}

#[test]
fn unsupported_text_anchor_is_not_symbol_deleted() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("notes.txt"), "retry later\n")?;
    git(&root, &["init", "-q"]);
    git(&root, &["config", "user.email", "dev@example.com"]);
    git(&root, &["config", "user.name", "dev"]);
    git(&root, &["add", "notes.txt"]);
    git(&root, &["commit", "-q", "-m", "init"]);
    let db = Connection::open_in_memory()?;
    let project = root.to_str().unwrap().to_owned();
    CodeIndex::new(&db, &project).refresh()?;
    let digest = format!(
        "v8:{}",
        blake3::hash(fs::read(root.join("notes.txt"))?.as_slice()).to_hex()
    );
    let stored = LocusRef {
        path: "notes.txt".into(),
        stable_id: String::new(),
        symbol_name: "retry".into(),
        body_hash: String::new(),
        file_digest: digest,
        signature: String::new(),
    };
    let hint = detect_drift(&db, &project, &stored)?;
    assert_ne!(hint.kind, DriftKind::SymbolDeleted, "{hint:?}");
    assert_eq!(hint.kind, DriftKind::Current, "{hint:?}");
    Ok(())
}

#[test]
fn member_access_rename_is_detected() -> Result<()> {
    let (tmp, db, project) = repo(
        "struct Counter;\nimpl Counter {\n    fn retry(&self) -> i32 {\n        self.retry()\n    }\n}\n",
    )?;
    let stored = locus(&project, &db, "retry")?;
    fs::write(
        tmp.path().join("lib.rs"),
        "struct Counter;\nimpl Counter {\n    fn again(&self) -> i32 {\n        self.again()\n    }\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    let hint = detect_drift(&db, &project, &stored)?;
    assert_eq!(hint.kind, DriftKind::SymbolRenamed, "{hint:?}");
    assert_eq!(hint.current_name.as_deref(), Some("Counter::again"));
    Ok(())
}

#[test]
fn legacy_hash_matches_the_qualified_method_when_names_collide() -> Result<()> {
    let src = "struct A;\nstruct B;\nimpl A {\n    fn keep() {\n        1;\n    }\n}\nimpl B {\n    fn keep() {\n        2;\n    }\n}\n";
    let (tmp, db, project) = repo(src)?;
    let mut stored = locus(&project, &db, "A::keep")?;
    stored.body_hash = main_legacy_hash("fn keep() {\n        1;\n    }", "keep");
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::Current,
        "legacy hash must bind to A::keep rather than the first keep method"
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "struct A;\nstruct B;\nimpl A {\n    fn keep() {\n        1;\n    }\n}\nimpl B {\n    fn keep() {\n        3;\n    }\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::Current,
        "editing B::keep must not stale A::keep"
    );

    fs::write(
        tmp.path().join("lib.rs"),
        "struct A;\nstruct B;\nimpl A {\n    fn keep() {\n        4;\n    }\n}\nimpl B {\n    fn keep() {\n        3;\n    }\n}\n",
    )?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::BodyChanged
    );
    Ok(())
}

#[test]
fn failed_refresh_does_not_mark_an_existing_symbol_deleted() -> Result<()> {
    let (_tmp, db, _project) = repo("fn keep() {\n    1;\n}\n")?;
    let other = tempfile::tempdir()?;
    let root = other.path().canonicalize()?;
    fs::write(root.join("lib.rs"), "fn keep() {\n    1;\n}\n")?;
    let project = root.to_str().unwrap().to_owned();
    let digest = format!(
        "v8:{}",
        blake3::hash(fs::read(root.join("lib.rs"))?.as_slice()).to_hex()
    );
    let stored = LocusRef {
        path: "lib.rs".into(),
        stable_id: String::new(),
        symbol_name: "keep".into(),
        body_hash: String::new(),
        file_digest: digest,
        signature: String::new(),
    };
    let hint = detect_drift(&db, &project, &stored)?;
    assert_ne!(hint.kind, DriftKind::SymbolDeleted, "{hint:?}");
    assert_eq!(hint.kind, DriftKind::Current, "{hint:?}");
    Ok(())
}

#[test]
fn signature_only_anchor_still_uses_file_digest() -> Result<()> {
    let (tmp, db, project) = repo("fn keep() {\n    1;\n}\n")?;
    let mut stored = locus(&project, &db, "keep")?;
    stored.body_hash.clear();
    fs::write(tmp.path().join("lib.rs"), "fn keep() {\n    2;\n}\n")?;
    CodeIndex::new(&db, &project).refresh()?;
    assert_eq!(
        detect_drift(&db, &project, &stored)?.kind,
        DriftKind::BodyChanged
    );
    Ok(())
}
