//! Repository visibility is a read grant on a reviewed rule. Its authoring
//! project still owns the proposal, evidence, review and revocation.
use crate::store::{READ, memory};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::{fs, io::Read};

fn pointer(path: &Path) -> Option<String> {
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(8193)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() <= 8192).then(|| text.trim_end_matches(['\n', '\r']).to_owned())
}

fn resolve(base: &Path, value: &str) -> Option<PathBuf> {
    base.join(value).canonicalize().ok()
}

/// Never trust a matching origin or a one-way .git pointer. Linked worktrees
/// have a reciprocal entry under the common repository's worktrees directory.
/// Read only Git administrative files, without running hooks or honoring GIT_DIR.
pub fn identity(project: &str) -> Option<String> {
    let root = Path::new(project);
    if root.canonicalize().ok()? != root {
        return None;
    }
    let dot = root.join(".git");
    let common = if dot.symlink_metadata().ok()?.is_dir() {
        dot
    } else {
        let admin = resolve(root, pointer(&dot)?.strip_prefix("gitdir: ")?)?;
        let common = resolve(&admin, &pointer(&admin.join("commondir"))?)?;
        if admin.parent()? != common.join("worktrees")
            || resolve(&admin, &pointer(&admin.join("gitdir"))?)? != dot
        {
            return None;
        }
        common
    };
    if !common.join("HEAD").is_file() || !common.join("objects").is_dir() {
        return None;
    }
    let mut hash = blake3::Hasher::new();
    hash.update(common.to_str()?.as_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = common.metadata().ok()?;
        hash.update(&metadata.dev().to_le_bytes());
        hash.update(&metadata.ino().to_le_bytes());
    }
    Some(hash.finalize().to_hex().to_string())
}

/// SQL for recall only. Do not broaden SCOPED, which also protects review,
/// source inspection, export and mutation. The only substitution is a locally
/// computed hex digest. Keep the original query plan for private databases.
pub fn recall_scope(db: &Connection, project: &str) -> Result<String> {
    scope(db, project, false)
}

/// Compare two published decisions even when local topic precedence selects
/// just one for delivery. A private local override continues to mask peers.
pub fn comparison_scope(db: &Connection, project: &str) -> Result<String> {
    scope(db, project, true)
}

fn scope(db: &Connection, project: &str, comparing: bool) -> Result<String> {
    let local = crate::curation::scope(db, project)?;
    if !db
        .prepare_cached("SELECT 1 FROM repository_memory LIMIT 1")?
        .exists([])?
    {
        return Ok(local);
    }
    let Some(key) = identity(project) else {
        return Ok(local);
    };
    let private_only = if comparing {
        format!(
            "AND NOT EXISTS (SELECT 1 FROM repository_memory r WHERE r.memory_id=l.id AND r.repository_key='{key}')"
        )
    } else {
        String::new()
    };
    // Start with the same set of local rows as SCOPED. Only add reviewed
    // foreign rules. Local decisions override a repository default by topic.
    Ok(format!(
        "WITH local AS ({} SELECT * FROM scoped),
              published AS ({} SELECT * FROM scoped
                WHERE status='active' AND project!=?1 AND id IN
                 (SELECT memory_id FROM repository_memory WHERE repository_key='{key}')),
              scoped AS (SELECT * FROM local UNION ALL
                SELECT * FROM published p WHERE NOT EXISTS (
                    SELECT 1 FROM local l WHERE l.status='active' AND l.topic=p.topic {private_only}
                )) ",
        local,
        crate::store::GLOBAL
    ))
}

/// Resolve a foreign rule without exposing the author's audit or source rows.
pub(crate) fn shared(
    db: &Connection,
    project: &str,
    id: i64,
    now: i64,
) -> Result<Option<crate::Memory>> {
    let scope = recall_scope(db, project)?;
    Ok(db
        .query_row(
            &format!("{scope}{READ} WHERE id=?3 AND project!=?1 AND status='active'"),
            params![project, now, id],
            memory,
        )
        .optional()?)
}
