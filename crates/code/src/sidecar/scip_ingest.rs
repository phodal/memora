//! Load a workspace SCIP index and upgrade Tree-sitter call edges.
use super::symbol_at;
use anyhow::{Context, Result};
use protobuf::Message;
use rusqlite::{Connection, params};
use scip::types::{Index, SymbolRole};
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

const MAX_SCIP_BYTES: u64 = 32 << 20;

pub fn ingest(db: &Connection, project: &str, root: &Path) -> Result<usize> {
    let Some(path) = discover(root) else {
        return Ok(0);
    };
    let meta =
        fs::metadata(&path).with_context(|| format!("stat SCIP index {}", path.display()))?;
    if meta.len() > MAX_SCIP_BYTES {
        return Ok(0);
    }
    let Ok(index_mtime) = meta.modified() else {
        return Ok(0);
    };
    let bytes = fs::read(&path).with_context(|| format!("read SCIP index {}", path.display()))?;
    let mut index = Index::parse_from_bytes(&bytes).context("parse SCIP index")?;
    index
        .documents
        .retain(|document| document_is_current(root, &document.relative_path, index_mtime));
    apply(db, project, &index)
}

fn document_is_current(root: &Path, relative: &str, index_mtime: SystemTime) -> bool {
    let path = relative.replace('\\', "/");
    if path.is_empty()
        || Path::new(&path).is_absolute()
        || Path::new(&path)
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::Prefix(_)))
    {
        return false;
    }
    let Ok(meta) = fs::metadata(root.join(&path)) else {
        return false;
    };
    meta.is_file()
        && meta
            .modified()
            .ok()
            .is_some_and(|mtime| mtime <= index_mtime)
}

fn discover(root: &Path) -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("MEMORA_SCIP_INDEX") {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    [
        root.join("index.scip"),
        root.join(".scip/index.scip"),
        root.join("scip/index.scip"),
    ]
    .into_iter()
    .find(|candidate| candidate.is_file())
}

fn symbol_key(path: &str, symbol: &str) -> String {
    if symbol.starts_with("local ") {
        format!("{path}\0{symbol}")
    } else {
        symbol.to_owned()
    }
}

fn occurrence_span(range: &[i32]) -> Option<(i64, i64, i64)> {
    let line = i64::from(*range.first()?) + 1;
    let start = i64::from(*range.get(1)?) + 1;
    let end = if range.len() >= 4 {
        i64::from(range[3]) + 1
    } else if range.len() == 3 {
        i64::from(range[2]) + 1
    } else {
        start + 1
    };
    Some((line, start, end.max(start)))
}

fn apply(db: &Connection, project: &str, index: &Index) -> Result<usize> {
    let mut definitions = HashMap::<String, (String, i64)>::new();
    for document in &index.documents {
        let path = document.relative_path.replace('\\', "/");
        if !indexed_path(db, project, &path)? {
            continue;
        }
        for occurrence in &document.occurrences {
            if occurrence.symbol_roles & (SymbolRole::Definition as i32) == 0 {
                continue;
            }
            let Some((line, _, _)) = occurrence_span(&occurrence.range) else {
                continue;
            };
            definitions.insert(symbol_key(&path, &occurrence.symbol), (path.clone(), line));
        }
    }
    let mut linked = 0usize;
    let mut matches = db.prepare_cached(
        "SELECT col FROM code_call
         WHERE caller=?1 AND line=?2 AND col>=?3 AND col<?4 AND target IS NULL",
    )?;
    let mut update = db.prepare_cached(
        "UPDATE code_call SET target=?1, resolution='scip', confidence=1.0
         WHERE caller=?2 AND line=?3 AND col=?4 AND target IS NULL",
    )?;
    for document in &index.documents {
        let path = document.relative_path.replace('\\', "/");
        if !indexed_path(db, project, &path)? {
            continue;
        }
        for occurrence in &document.occurrences {
            if occurrence.symbol_roles & (SymbolRole::Definition as i32) != 0 {
                continue;
            }
            let Some((def_path, def_line)) =
                definitions.get(&symbol_key(&path, &occurrence.symbol))
            else {
                continue;
            };
            let Some((line, start, end)) = occurrence_span(&occurrence.range) else {
                continue;
            };
            let Some(caller) = symbol_at(db, project, &path, line)? else {
                continue;
            };
            let Some(target) = symbol_at(db, project, def_path, *def_line)? else {
                continue;
            };
            if caller == target {
                continue;
            }
            let cols = matches
                .query_map(params![caller, line, start, end], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if cols.len() != 1 {
                continue;
            }
            linked += update.execute(params![target, caller, line, cols[0]])?;
        }
    }
    Ok(linked)
}

fn indexed_path(db: &Connection, project: &str, path: &str) -> Result<bool> {
    Ok(db
        .prepare_cached("SELECT 1 FROM code_file WHERE project=?1 AND path=?2")?
        .exists(params![project, path])?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use scip::types::{Document, Occurrence};

    fn fixture() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        db.execute(
            "INSERT INTO code_file(id,project,path,digest) VALUES(1,'/p','src/lib.rs','a'),(2,'/p','src/util.rs','b')",
            [],
        )?;
        db.execute(
            "INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
             VALUES(1,1,'run','run','function',1,4,'fn run(){ helper(); other(); }','[]'),
                    (2,2,'helper','helper','function',1,2,'fn helper(){}','[]'),
                    (3,2,'other','other','function',3,4,'fn other(){}','[]')",
            [],
        )?;
        Ok(db)
    }

    fn index_with(reference: Occurrence) -> Index {
        let mut index = Index::new();
        index.documents.push(Document {
            relative_path: "src/util.rs".into(),
            occurrences: vec![
                Occurrence {
                    range: vec![0, 3, 0, 9],
                    symbol: "helper#".into(),
                    symbol_roles: SymbolRole::Definition as i32,
                    ..Default::default()
                },
                Occurrence {
                    range: vec![2, 3, 2, 8],
                    symbol: "other#".into(),
                    symbol_roles: SymbolRole::Definition as i32,
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        index.documents.push(Document {
            relative_path: "src/lib.rs".into(),
            occurrences: vec![reference],
            ..Default::default()
        });
        index
    }

    #[test]
    fn scip_references_upgrade_unresolved_calls() -> Result<()> {
        let db = fixture()?;
        db.execute(
            "INSERT INTO code_call(caller,name,receiver,line,col,target,resolution,confidence)
             VALUES(1,'helper','',2,12,NULL,'unresolved',0.2)",
            [],
        )?;
        let index = index_with(Occurrence {
            range: vec![1, 11, 1, 17],
            symbol: "helper#".into(),
            symbol_roles: 0,
            ..Default::default()
        });
        assert_eq!(apply(&db, "/p", &index)?, 1);
        let (target, resolution, confidence): (i64, String, f64) = db.query_row(
            "SELECT target,resolution,confidence FROM code_call WHERE caller=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(target, 2);
        assert_eq!(resolution, "scip");
        assert_eq!(confidence, 1.0);
        Ok(())
    }

    #[test]
    fn scip_reference_updates_only_the_matched_call_on_a_shared_line() -> Result<()> {
        let db = fixture()?;
        db.execute(
            "INSERT INTO code_call(caller,name,receiver,line,col,target,resolution,confidence)
             VALUES(1,'helper','',2,12,NULL,'unresolved',0.2),
                    (1,'other','',2,22,NULL,'unresolved',0.2)",
            [],
        )?;
        let index = index_with(Occurrence {
            range: vec![1, 11, 1, 17],
            symbol: "helper#".into(),
            symbol_roles: 0,
            ..Default::default()
        });
        assert_eq!(apply(&db, "/p", &index)?, 1);
        let helper: Option<i64> = db.query_row(
            "SELECT target FROM code_call WHERE name='helper'",
            [],
            |r| r.get(0),
        )?;
        let other: Option<i64> =
            db.query_row("SELECT target FROM code_call WHERE name='other'", [], |r| {
                r.get(0)
            })?;
        assert_eq!(helper, Some(2));
        assert_eq!(other, None);
        Ok(())
    }

    #[test]
    fn scip_ingest_skips_documents_newer_than_the_index() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(root.join("src/lib.rs"), "fn run(){ helper(); }\n")?;
        std::fs::write(root.join("src/util.rs"), "fn helper(){}\nfn other(){}\n")?;
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let project = root.to_str().unwrap();
        db.execute(
            "INSERT INTO code_file(id,project,path,digest) VALUES(1,?1,'src/lib.rs','a'),(2,?1,'src/util.rs','b')",
            [project],
        )?;
        db.execute(
            "INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
             VALUES(1,1,'run','run','function',1,4,'fn run(){ helper(); other(); }','[]'),
                    (2,2,'helper','helper','function',1,2,'fn helper(){}','[]'),
                    (3,2,'other','other','function',3,4,'fn other(){}','[]')",
            [],
        )?;
        db.execute(
            "INSERT INTO code_call(caller,name,receiver,line,col,target,resolution,confidence)
             VALUES(1,'helper','',2,12,NULL,'unresolved',0.2)",
            [],
        )?;
        let index = index_with(Occurrence {
            range: vec![1, 11, 1, 17],
            symbol: "helper#".into(),
            symbol_roles: 0,
            ..Default::default()
        });
        let scip_path = root.join("index.scip");
        std::fs::write(&scip_path, index.write_to_bytes()?)?;
        let older = std::time::SystemTime::now() - std::time::Duration::from_secs(30);
        let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
        std::fs::OpenOptions::new()
            .write(true)
            .open(root.join("src/lib.rs"))?
            .set_modified(older)?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(root.join("src/util.rs"))?
            .set_modified(older)?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(&scip_path)?
            .set_modified(std::time::SystemTime::now())?;
        assert_eq!(ingest(&db, project, &root)?, 1);

        db.execute(
            "UPDATE code_call SET target=NULL, resolution='unresolved', confidence=0.2",
            [],
        )?;
        std::fs::OpenOptions::new()
            .write(true)
            .open(root.join("src/lib.rs"))?
            .set_modified(newer)?;
        assert_eq!(ingest(&db, project, &root)?, 0);
        let target: Option<i64> =
            db.query_row("SELECT target FROM code_call WHERE caller=1", [], |r| {
                r.get(0)
            })?;
        assert_eq!(target, None);
        Ok(())
    }

    #[test]
    fn scip_type_reference_does_not_overwrite_a_call_target() -> Result<()> {
        let db = fixture()?;
        db.execute(
            "INSERT INTO code_call(caller,name,receiver,line,col,target,resolution,confidence)
             VALUES(1,'helper','',2,12,2,'local',0.8)",
            [],
        )?;
        let index = index_with(Occurrence {
            range: vec![1, 0, 1, 4],
            symbol: "helper#".into(),
            symbol_roles: 0,
            ..Default::default()
        });
        assert_eq!(apply(&db, "/p", &index)?, 0);
        let (target, resolution): (i64, String) = db.query_row(
            "SELECT target,resolution FROM code_call WHERE caller=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!(target, 2);
        assert_eq!(resolution, "local");
        Ok(())
    }
}
