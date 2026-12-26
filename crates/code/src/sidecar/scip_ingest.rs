//! Load a workspace SCIP index and upgrade Tree-sitter call edges.
use super::symbol_at;
use anyhow::{Context, Result};
use protobuf::Message;
use rusqlite::{Connection, params};
use scip::types::{Index, SymbolRole};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

pub fn ingest(db: &Connection, project: &str, root: &Path) -> Result<usize> {
    let Some(path) = discover(root) else {
        return Ok(0);
    };
    let bytes = fs::read(&path).with_context(|| format!("read SCIP index {}", path.display()))?;
    let index = Index::parse_from_bytes(&bytes).context("parse SCIP index")?;
    apply(db, project, &index)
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

fn apply(db: &Connection, project: &str, index: &Index) -> Result<usize> {
    let mut definitions = HashMap::<String, (String, i64)>::new();
    for document in &index.documents {
        let path = document.relative_path.replace('\\', "/");
        for occurrence in &document.occurrences {
            if occurrence.symbol_roles & (SymbolRole::Definition as i32) == 0 {
                continue;
            }
            let line = occurrence.range.first().copied().unwrap_or(0) as i64 + 1;
            definitions.insert(occurrence.symbol.clone(), (path.clone(), line));
        }
    }
    let mut linked = 0usize;
    let mut update = db.prepare_cached(
        "UPDATE code_call SET target=?1, resolution='scip', confidence=1.0
         WHERE caller=?2 AND line=?3 AND (target IS NULL OR confidence<1.0)",
    )?;
    for document in &index.documents {
        let path = document.relative_path.replace('\\', "/");
        for occurrence in &document.occurrences {
            if occurrence.symbol_roles & (SymbolRole::Definition as i32) != 0 {
                continue;
            }
            let Some((def_path, def_line)) = definitions.get(&occurrence.symbol) else {
                continue;
            };
            let line = occurrence.range.first().copied().unwrap_or(0) as i64 + 1;
            let Some(caller) = symbol_at(db, project, &path, line)? else {
                continue;
            };
            let Some(target) = symbol_at(db, project, def_path, *def_line)? else {
                continue;
            };
            if caller == target {
                continue;
            }
            linked += update.execute(params![target, caller, line])?;
        }
    }
    Ok(linked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use scip::types::{Document, Occurrence};

    #[test]
    fn scip_references_upgrade_unresolved_calls() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        db.execute(
            "INSERT INTO code_file(id,project,path,digest) VALUES(1,'/p','src/lib.rs','a'),(2,'/p','src/util.rs','b')",
            [],
        )?;
        db.execute(
            "INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
             VALUES(1,1,'run','run','function',1,3,'fn run(){ helper(); }','[]'),
                    (2,2,'helper','helper','function',1,2,'fn helper(){}','[]')",
            [],
        )?;
        db.execute(
            "INSERT INTO code_call(caller,name,receiver,line,col,target,resolution,confidence)
             VALUES(1,'helper','',2,0,NULL,'unresolved',0.2)",
            [],
        )?;
        let mut index = Index::new();
        index.documents.push(Document {
            relative_path: "src/util.rs".into(),
            occurrences: vec![Occurrence {
                range: vec![0, 0, 0, 6],
                symbol: "helper#".into(),
                symbol_roles: SymbolRole::Definition as i32,
                ..Default::default()
            }],
            ..Default::default()
        });
        index.documents.push(Document {
            relative_path: "src/lib.rs".into(),
            occurrences: vec![Occurrence {
                range: vec![1, 0, 1, 6],
                symbol: "helper#".into(),
                symbol_roles: 0,
                ..Default::default()
            }],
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
}
