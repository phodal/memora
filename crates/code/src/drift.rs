//! Recall-time comparison of a stored code locus against the working tree
//! and the current project index. Detection never mutates review state.
mod python;
use crate::CodeIndex;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftKind {
    Current,
    FileMissing,
    SymbolDeleted,
    SymbolRenamed,
    SymbolMoved,
    SignatureChanged,
    BodyChanged,
    Unverifiable,
}

impl DriftKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Current => "current",
            Self::FileMissing => "file_missing",
            Self::SymbolDeleted => "symbol_deleted",
            Self::SymbolRenamed => "symbol_renamed",
            Self::SymbolMoved => "symbol_moved",
            Self::SignatureChanged => "signature_changed",
            Self::BodyChanged => "body_changed",
            Self::Unverifiable => "unverifiable",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocusRef {
    pub path: String,
    #[serde(default)]
    pub stable_id: String,
    #[serde(default)]
    pub symbol_name: String,
    #[serde(default)]
    pub body_hash: String,
    #[serde(default)]
    pub file_digest: String,
    #[serde(default)]
    pub signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DriftHint {
    pub path: String,
    pub stable_id: String,
    pub symbol_name: String,
    pub kind: DriftKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_stable_id: Option<String>,
}

#[derive(Clone, Debug)]
struct LiveSymbol {
    path: String,
    name: String,
    qualified: String,
    stable_id: String,
    signature: String,
    body_hash: String,
}

fn read_worktree_bytes(project: &str, path: &str) -> Option<Vec<u8>> {
    let file = Path::new(project).join(path);
    let meta = file.symlink_metadata().ok()?;
    if !meta.is_file() {
        return None;
    }
    std::fs::read(file).ok()
}

fn file_digest_bytes(bytes: &[u8]) -> String {
    format!("v8:{}", blake3::hash(bytes).to_hex())
}

fn digest_hex(digest: &str) -> &str {
    digest.rsplit(':').next().unwrap_or(digest)
}

fn digest_matches(left: &str, right: &str) -> bool {
    left == right
        || (!left.is_empty() && !right.is_empty() && digest_hex(left) == digest_hex(right))
}

fn table_ready(db: &Connection) -> bool {
    db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_symbol'")
        .and_then(|mut s| s.exists([]))
        .unwrap_or(false)
}

fn column_ready(db: &Connection, column: &str) -> bool {
    db.prepare("SELECT 1 FROM pragma_table_info('code_symbol') WHERE name=?1")
        .and_then(|mut s| s.exists([column]))
        .unwrap_or(false)
}

// Take the anchored file digest from the same SQLite snapshot as its symbols.
// A failed or concurrent refresh can leave an older symbol table readable.
fn load_symbols(
    db: &Connection,
    project: &str,
    anchor: &str,
) -> Result<(Vec<LiveSymbol>, Option<String>)> {
    if !table_ready(db) {
        return Ok((Vec::new(), None));
    }
    let stable = if column_ready(db, "stable_id") {
        "COALESCE(s.stable_id,'')"
    } else {
        "''"
    };
    let signature = if column_ready(db, "signature") {
        "COALESCE(s.signature,'')"
    } else {
        "''"
    };
    let body = if column_ready(db, "body_hash") {
        "COALESCE(s.body_hash,'')"
    } else {
        "''"
    };
    let mut stmt = db.prepare(&format!(
        "SELECT f.path,s.name,s.qualified,{stable},{signature},{body},f.digest
         FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?"
    ))?;
    let mut digest = None;
    let rows = stmt.query_map([project], |r| {
        let path: String = r.get(0)?;
        if digest.is_none() && path == anchor {
            digest = Some(r.get(6)?);
        }
        Ok(LiveSymbol {
            path,
            name: r.get(1)?,
            qualified: r.get(2)?,
            stable_id: r.get(3)?,
            signature: r.get(4)?,
            body_hash: r.get(5)?,
        })
    })?;
    Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, digest))
}

fn indexed_digest(db: &Connection, project: &str, path: &str) -> Result<Option<String>> {
    if !table_ready(db) {
        return Ok(None);
    }
    Ok(db
        .query_row(
            "SELECT digest FROM code_file WHERE project=? AND path=?",
            params![project, path],
            |r| r.get(0),
        )
        .optional()?)
}

fn names_match(symbol: &LiveSymbol, locus: &LocusRef) -> bool {
    if locus.symbol_name.is_empty() {
        return false;
    }
    symbol.name == locus.symbol_name || symbol.qualified == locus.symbol_name
}

fn find_by_stable<'a>(symbols: &'a [LiveSymbol], stable_id: &str) -> Option<&'a LiveSymbol> {
    if stable_id.is_empty() {
        return None;
    }
    symbols.iter().find(|s| s.stable_id == stable_id)
}

/// Compare one stored locus with the live worktree and optional index rows.
pub fn detect(db: &Connection, project: &str, locus: &LocusRef) -> Result<DriftHint> {
    let mut hint = DriftHint {
        path: locus.path.clone(),
        stable_id: locus.stable_id.clone(),
        symbol_name: locus.symbol_name.clone(),
        kind: DriftKind::Current,
        current_path: None,
        current_name: None,
        current_stable_id: None,
    };
    let parsed = crate::parse::supports(Path::new(&locus.path));
    let live_bytes = read_worktree_bytes(project, &locus.path);
    if parsed
        && let Some(bytes) = live_bytes.as_ref()
        && table_ready(db)
    {
        let live = file_digest_bytes(bytes);
        let indexed = indexed_digest(db, project, &locus.path).ok().flatten();
        if indexed
            .as_ref()
            .is_none_or(|digest| !digest_matches(digest, &live))
        {
            let _ = CodeIndex::new(db, project).refresh();
        }
    }
    let live_bytes = read_worktree_bytes(project, &locus.path);
    if live_bytes.is_none() {
        let (symbols, _) = load_symbols(db, project, &locus.path)?;
        if let Some(found) = find_moved_or_renamed(&symbols, locus, project)
            && read_worktree_bytes(project, &found.path).is_some()
            && (found.path != locus.path || !names_match(found, locus))
        {
            hint.kind = if found.path != locus.path {
                DriftKind::SymbolMoved
            } else {
                DriftKind::SymbolRenamed
            };
            hint.current_path = Some(found.path.clone());
            hint.current_name = Some(found.qualified.clone());
            hint.current_stable_id = Some(found.stable_id.clone());
            return Ok(hint);
        }
        hint.kind = DriftKind::FileMissing;
        return Ok(hint);
    }
    let live_digest = file_digest_bytes(live_bytes.as_ref().unwrap());
    let (symbols, snapshot) = load_symbols(db, project, &locus.path)?;
    if !parsed || (locus.stable_id.is_empty() && locus.symbol_name.is_empty()) {
        if !locus.file_digest.is_empty() && !digest_matches(&locus.file_digest, &live_digest) {
            hint.kind = DriftKind::BodyChanged;
        } else if parsed
            && let Some(indexed) = indexed_digest(db, project, &locus.path)?
            && !digest_matches(&indexed, &live_digest)
        {
            hint.kind = DriftKind::BodyChanged;
        }
        return Ok(hint);
    }

    if snapshot.is_some_and(|digest| !digest_matches(&digest, &live_digest)) {
        hint.kind = DriftKind::Unverifiable;
        return Ok(hint);
    }

    // A name with multiple declarations is only as specific as the
    // captured file. Older stores may have filled a stable ID by picking
    // the first declaration, so a named locus alone cannot prove which
    // unchanged declaration the decision was originally about.
    if !locus.symbol_name.is_empty()
        && symbols
            .iter()
            .filter(|symbol| symbol.path == locus.path && names_match(symbol, locus))
            .nth(1)
            .is_some()
    {
        hint.kind = if locus.file_digest.is_empty() {
            DriftKind::Unverifiable
        } else if !digest_matches(&locus.file_digest, &live_digest) {
            DriftKind::BodyChanged
        } else {
            DriftKind::Current
        };
        return Ok(hint);
    }
    if let Some(current) = find_by_stable(&symbols, &locus.stable_id) {
        return Ok(classify_match(hint, locus, current, &live_digest, project));
    }

    let same_path: Vec<_> = symbols.iter().filter(|s| s.path == locus.path).collect();
    if let Some(current) = same_path.iter().find(|s| names_match(s, locus)) {
        return Ok(classify_match(hint, locus, current, &live_digest, project));
    }

    if !locus.symbol_name.is_empty()
        && let Some(renamed) = unique_rename(&same_path, locus, project)
    {
        hint.kind = DriftKind::SymbolRenamed;
        hint.current_path = Some(renamed.path.clone());
        hint.current_name = Some(renamed.qualified.clone());
        hint.current_stable_id = Some(renamed.stable_id.clone());
        return Ok(hint);
    }

    if let Some(moved) = unique_move(&symbols, locus, project) {
        hint.kind = DriftKind::SymbolMoved;
        hint.current_path = Some(moved.path.clone());
        hint.current_name = Some(moved.qualified.clone());
        hint.current_stable_id = Some(moved.stable_id.clone());
        return Ok(hint);
    }

    if !locus.symbol_name.is_empty() || !locus.stable_id.is_empty() {
        if symbols.is_empty() {
            hint.kind = if table_ready(db) {
                // The index is available and this project currently has no
                // symbols, so a symbol-anchored memory is stale rather than
                // merely unverifiable.
                DriftKind::SymbolDeleted
            } else if !locus.file_digest.is_empty()
                && digest_matches(&locus.file_digest, &live_digest)
            {
                DriftKind::Current
            } else {
                DriftKind::Unverifiable
            };
            return Ok(hint);
        }
        hint.kind = DriftKind::SymbolDeleted;
        return Ok(hint);
    }

    Ok(hint)
}

fn classify_match(
    mut hint: DriftHint,
    locus: &LocusRef,
    current: &LiveSymbol,
    live_digest: &str,
    project: &str,
) -> DriftHint {
    hint.current_path = Some(current.path.clone());
    hint.current_name = Some(current.qualified.clone());
    hint.current_stable_id = Some(current.stable_id.clone());
    if current.path != locus.path {
        hint.kind = DriftKind::SymbolMoved;
        return hint;
    }
    if !locus.symbol_name.is_empty() && !names_match(current, locus) {
        hint.kind = DriftKind::SymbolRenamed;
        return hint;
    }
    let signature_changed = !locus.signature.is_empty() && current.signature != locus.signature;
    if signature_changed
        || (!locus.body_hash.is_empty() && !body_hash_matches(locus, current, project))
    {
        if python::equivalent(locus, current, project, live_digest) {
            return hint;
        }
        hint.kind = if signature_changed {
            DriftKind::SignatureChanged
        } else {
            DriftKind::BodyChanged
        };
        return hint;
    }
    // Only a stored body hash can skip the file digest. Signature-only
    // anchors still need the digest so a body-only edit is not treated as
    // current. Knowledge nodes without hashes also fall back to the digest.
    let checked_symbol_body = !locus.body_hash.is_empty();
    if !checked_symbol_body
        && !locus.file_digest.is_empty()
        && !digest_matches(&locus.file_digest, live_digest)
    {
        hint.kind = DriftKind::BodyChanged;
        return hint;
    }
    hint.kind = DriftKind::Current;
    hint
}

fn body_hash_matches(locus: &LocusRef, current: &LiveSymbol, project: &str) -> bool {
    if locus.body_hash == current.body_hash {
        return true;
    }
    if crate::lang::is_versioned_body_hash(&locus.body_hash) {
        return false;
    }
    live_legacy_hash(current, project).is_some_and(|legacy| legacy == locus.body_hash)
}

fn live_legacy_hash(current: &LiveSymbol, project: &str) -> Option<String> {
    // The live index stores the versioned hash. Recompute the legacy digest
    // from the current file so older memory_locus rows stay comparable.
    let path = Path::new(project).join(&current.path);
    let src = std::fs::read_to_string(&path).ok()?;
    let hashes = crate::parse::legacy_body_hashes(Path::new(&current.path), &src).ok()?;
    hashes.into_iter().find_map(|(name, qualified, hash)| {
        (name == current.name || qualified == current.qualified || name == current.qualified)
            .then_some(hash)
    })
}

fn unique_rename<'a>(
    same_path: &[&'a LiveSymbol],
    locus: &LocusRef,
    project: &str,
) -> Option<&'a LiveSymbol> {
    if locus.body_hash.is_empty() {
        return None;
    }
    let matches: Vec<_> = same_path
        .iter()
        .copied()
        .filter(|s| body_hash_matches(locus, s, project) && !names_match(s, locus))
        .collect();
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

fn unique_move<'a>(
    symbols: &'a [LiveSymbol],
    locus: &LocusRef,
    project: &str,
) -> Option<&'a LiveSymbol> {
    let matches: Vec<_> = symbols
        .iter()
        .filter(|s| {
            s.path != locus.path
                && ((!locus.body_hash.is_empty() && body_hash_matches(locus, s, project))
                    || (!locus.stable_id.is_empty() && s.stable_id == locus.stable_id)
                    || (locus.body_hash.is_empty()
                        && names_match(s, locus)
                        && symbols
                            .iter()
                            .filter(|other| names_match(other, locus))
                            .count()
                            == 1))
        })
        .collect();
    if matches.len() == 1 {
        Some(matches[0])
    } else {
        None
    }
}

fn find_moved_or_renamed<'a>(
    symbols: &'a [LiveSymbol],
    locus: &LocusRef,
    project: &str,
) -> Option<&'a LiveSymbol> {
    unique_move(symbols, locus, project).or_else(|| {
        let same_path: Vec<_> = symbols.iter().filter(|s| s.path == locus.path).collect();
        unique_rename(&same_path, locus, project)
    })
}

impl CodeIndex<'_> {
    /// Detect drift for one locus. Does not refresh or rewrite the index.
    pub fn detect_drift(&self, locus: &LocusRef) -> Result<DriftHint> {
        detect(self.db, self.project, locus)
    }
}
