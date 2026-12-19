//! Persistent cache contract for committed-tree graph and snapshot products.
//!
//! The cache is deliberately keyed by every input that can shape a committed
//! graph. A cache hit is useful only after the stored envelope has been
//! compared with the requested key again. Corrupt or stale entries are treated
//! as misses and removed.
use crate::{RevRelation, RevSymbol, RevisionGraph, STABLE_ID_VERSION, blob, git::GitRepo};
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

const CACHE_VERSION: &str = "revision-cache-v1";
const MAX_GRAPH_BYTES: usize = 64 * 1024 * 1024;
const MAX_SNAPSHOT_BYTES: usize = 128 * 1024 * 1024;
const MAX_ENTRIES: i64 = 64;

#[derive(Clone, Debug)]
pub(crate) struct Key {
    pub(crate) digest: Vec<u8>,
    pub(crate) family: String,
    pub(crate) repository: [u8; 32],
    pub(crate) revision: String,
    pub(crate) tree: String,
    pub(crate) profile: String,
    pub(crate) files_digest: String,
    pub(crate) policy_digest: String,
    pub(crate) history_digest: String,
}

impl Key {
    pub(crate) fn new(
        repo: &GitRepo,
        revision: &str,
        family: &str,
        profile: &str,
        paths: &[String],
        policy: &[u8],
        history: &[u8],
    ) -> Result<Self> {
        let repository = repo.repository_key()?;
        let tree = repo.tree(revision)?;
        let files_digest = digest_paths(paths);
        let policy_digest = digest_bytes(policy);
        let history_digest = digest_bytes(history);
        let digest = digest_parts(&[
            CACHE_VERSION.as_bytes(),
            family.as_bytes(),
            &repository,
            revision.as_bytes(),
            tree.as_bytes(),
            profile.as_bytes(),
            files_digest.as_bytes(),
            policy_digest.as_bytes(),
            history_digest.as_bytes(),
            &blob::version(),
            STABLE_ID_VERSION.as_bytes(),
        ]);
        Ok(Self {
            digest: digest.to_vec(),
            family: family.into(),
            repository,
            revision: revision.into(),
            tree,
            profile: profile.into(),
            files_digest,
            policy_digest,
            history_digest,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredGraph {
    revision: String,
    tree: String,
    files: BTreeMap<String, String>,
    symbols: Vec<RevSymbol>,
    relations: Vec<RevRelation>,
    externals: BTreeSet<String>,
    manifests: Vec<(PathBuf, String)>,
}

impl StoredGraph {
    fn from_graph(graph: &RevisionGraph) -> Self {
        Self {
            revision: graph.rev.clone(),
            tree: graph.tree.clone(),
            files: graph.files.clone(),
            symbols: graph.symbols.clone(),
            relations: graph.relations.clone(),
            externals: graph.externals.clone(),
            manifests: graph.manifests.clone(),
        }
    }

    fn into_graph(self) -> RevisionGraph {
        RevisionGraph {
            rev: self.revision,
            tree: self.tree,
            files: self.files,
            symbols: self.symbols,
            relations: self.relations,
            externals: self.externals,
            manifests: self.manifests,
            parsed: BTreeMap::new(),
        }
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn digest_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn digest_paths(paths: &[String]) -> String {
    let mut hasher = blake3::Hasher::new();
    for path in paths {
        hasher.update(&(path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn digest_parts(parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    for part in parts {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    *hasher.finalize().as_bytes()
}

pub(crate) fn ensure(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS code_revision_cache(
            cache_key BLOB PRIMARY KEY,
            family TEXT NOT NULL,
            cache_version TEXT NOT NULL,
            repository BLOB NOT NULL,
            revision TEXT NOT NULL,
            tree TEXT NOT NULL,
            profile TEXT NOT NULL,
            files_digest TEXT NOT NULL,
            policy_digest TEXT NOT NULL,
            history_digest TEXT NOT NULL,
            payload BLOB NOT NULL,
            created_at INTEGER NOT NULL,
            accessed_at INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS code_revision_cache_accessed
            ON code_revision_cache(accessed_at);",
    )?;
    Ok(())
}

fn matches(row: &rusqlite::Row<'_>, key: &Key) -> rusqlite::Result<bool> {
    Ok(row.get::<_, String>(0)? == key.family
        && row.get::<_, String>(1)? == CACHE_VERSION
        && row.get::<_, Vec<u8>>(2)? == key.repository
        && row.get::<_, String>(3)? == key.revision
        && row.get::<_, String>(4)? == key.tree
        && row.get::<_, String>(5)? == key.profile
        && row.get::<_, String>(6)? == key.files_digest
        && row.get::<_, String>(7)? == key.policy_digest
        && row.get::<_, String>(8)? == key.history_digest)
}

pub(crate) fn load_graph(db: &Connection, key: &Key) -> Result<Option<RevisionGraph>> {
    ensure(db)?;
    let row = db
        .query_row(
            "SELECT family,cache_version,repository,revision,tree,profile,files_digest,
                    policy_digest,history_digest,payload
             FROM code_revision_cache WHERE cache_key=? AND family='graph'",
            [key.digest.as_slice()],
            |row| {
                let valid = matches(row, key)?;
                let payload: Vec<u8> = row.get(9)?;
                Ok((valid, payload))
            },
        )
        .optional()?;
    let Some((valid, payload)) = row else {
        return Ok(None);
    };
    if !valid || payload.len() > MAX_GRAPH_BYTES {
        remove(db, &key.digest)?;
        return Ok(None);
    }
    let graph = match serde_json::from_slice::<StoredGraph>(&payload) {
        Ok(graph) if graph.revision == key.revision && graph.tree == key.tree => graph.into_graph(),
        _ => {
            remove(db, &key.digest)?;
            return Ok(None);
        }
    };
    touch(db, &key.digest)?;
    Ok(Some(graph))
}

pub(crate) fn store_graph(db: &Connection, key: &Key, graph: &RevisionGraph) -> Result<()> {
    let payload = serde_json::to_vec(&StoredGraph::from_graph(graph))?;
    if payload.len() > MAX_GRAPH_BYTES {
        return Ok(());
    }
    store(db, key, &payload)
}

pub(crate) fn load_snapshot(db: &Connection, key: &Key) -> Result<Option<String>> {
    ensure(db)?;
    let row = db
        .query_row(
            "SELECT family,cache_version,repository,revision,tree,profile,files_digest,
                    policy_digest,history_digest,payload
             FROM code_revision_cache WHERE cache_key=? AND family='snapshot'",
            [key.digest.as_slice()],
            |row| {
                let valid = matches(row, key)?;
                let payload: Vec<u8> = row.get(9)?;
                Ok((valid, payload))
            },
        )
        .optional()?;
    let Some((valid, payload)) = row else {
        return Ok(None);
    };
    if !valid || payload.len() > MAX_SNAPSHOT_BYTES {
        remove(db, &key.digest)?;
        return Ok(None);
    }
    let snapshot = match String::from_utf8(payload) {
        Ok(snapshot) => snapshot,
        Err(_) => {
            remove(db, &key.digest)?;
            return Ok(None);
        }
    };
    touch(db, &key.digest)?;
    Ok(Some(snapshot))
}

pub(crate) fn store_snapshot(db: &Connection, key: &Key, snapshot: &str) -> Result<()> {
    if snapshot.len() > MAX_SNAPSHOT_BYTES {
        return Ok(());
    }
    store(db, key, snapshot.as_bytes())
}

fn store(db: &Connection, key: &Key, payload: &[u8]) -> Result<()> {
    ensure(db)?;
    let timestamp = now();
    db.execute(
        "INSERT INTO code_revision_cache(
            cache_key,family,cache_version,repository,revision,tree,profile,files_digest,
            policy_digest,history_digest,payload,created_at,accessed_at)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)
         ON CONFLICT(cache_key) DO UPDATE SET
            payload=excluded.payload, accessed_at=excluded.accessed_at",
        params![
            key.digest,
            key.family,
            CACHE_VERSION,
            key.repository.to_vec(),
            key.revision,
            key.tree,
            key.profile,
            key.files_digest,
            key.policy_digest,
            key.history_digest,
            payload,
            timestamp,
            timestamp,
        ],
    )?;
    db.execute(
        "DELETE FROM code_revision_cache WHERE cache_key IN (
            SELECT cache_key FROM code_revision_cache
            ORDER BY accessed_at DESC, cache_key DESC LIMIT -1 OFFSET ?)",
        [MAX_ENTRIES],
    )?;
    Ok(())
}

fn touch(db: &Connection, key: &[u8]) -> Result<()> {
    db.execute(
        "UPDATE code_revision_cache SET accessed_at=? WHERE cache_key=?",
        params![now(), key],
    )?;
    Ok(())
}

fn remove(db: &Connection, key: &[u8]) -> Result<()> {
    db.execute("DELETE FROM code_revision_cache WHERE cache_key=?", [key])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_digest_is_order_sensitive() {
        let left = vec!["a.rs".into(), "b.rs".into()];
        let right = vec!["b.rs".into(), "a.rs".into()];
        assert_ne!(digest_paths(&left), digest_paths(&right));
    }

    #[test]
    fn parts_are_length_delimited() {
        assert_ne!(digest_parts(&[b"ab", b"c"]), digest_parts(&[b"a", b"bc"]));
    }
}
