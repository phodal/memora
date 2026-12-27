//! Attach recall-time code drift hints without changing review state.
use crate::MemoraService;
use anyhow::Result;
use memora_memory::CodeLocus;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct RecallDrift {
    pub memory_id: i64,
    pub hints: Vec<DriftHintView>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DriftHintView {
    pub path: String,
    pub stable_id: String,
    pub symbol_name: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_name: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct KnowledgeDrift {
    pub id: String,
    pub path: Option<String>,
    pub symbol_id: Option<String>,
    pub kind: String,
}

pub fn populate_locus(service: &MemoraService, locus: &mut CodeLocus) -> Result<()> {
    locus.validate()?;
    let path = std::path::Path::new(service.project()).join(&locus.path);
    if locus.file_digest.is_empty()
        && let Ok(bytes) = std::fs::read(&path)
    {
        locus.file_digest = format!("v8:{}", blake3::hash(&bytes).to_hex());
    }
    #[cfg(feature = "code")]
    {
        if !locus.stable_id.is_empty() || !locus.symbol_name.is_empty() {
            populate_symbol_metadata(service, locus)?;
        } else if locus.file_digest.is_empty() {
            populate_file_digest(service, locus)?;
        }
    }
    Ok(())
}

#[cfg(feature = "code")]
fn table_ready(service: &MemoraService) -> bool {
    service
        .connection()
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_symbol'")
        .and_then(|mut s| s.exists([]))
        .unwrap_or(false)
}

#[cfg(feature = "code")]
fn column_ready(service: &MemoraService, column: &str) -> bool {
    service
        .connection()
        .prepare("SELECT 1 FROM pragma_table_info('code_symbol') WHERE name=?1")
        .and_then(|mut s| s.exists([column]))
        .unwrap_or(false)
}

#[cfg(feature = "code")]
fn populate_file_digest(service: &MemoraService, locus: &mut CodeLocus) -> Result<()> {
    if !table_ready(service) {
        return Ok(());
    }
    let digest: Option<String> = service
        .connection()
        .query_row(
            "SELECT digest FROM code_file WHERE project=? AND path=?",
            rusqlite::params![service.project(), locus.path],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(digest) = digest
        && locus.file_digest.is_empty()
    {
        locus.file_digest = digest;
    }
    Ok(())
}

#[cfg(feature = "code")]
fn populate_symbol_metadata(service: &MemoraService, locus: &mut CodeLocus) -> Result<()> {
    if !table_ready(service)
        || !column_ready(service, "stable_id")
        || !column_ready(service, "body_hash")
        || !column_ready(service, "signature")
    {
        return Ok(());
    }
    let mut stmt = service.connection().prepare(
        "SELECT s.stable_id,s.body_hash,s.signature,f.digest
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 AND f.path=?2
           AND ((?3 != '' AND s.stable_id=?3)
              OR (?3 = '' AND ?4 != '' AND (s.name=?4 OR s.qualified=?4)))
         LIMIT 2",
    )?;
    let mut rows = stmt.query(rusqlite::params![
        service.project(),
        locus.path,
        locus.stable_id,
        locus.symbol_name,
    ])?;
    let Some(row) = rows.next()? else {
        return Ok(());
    };
    let stable = row.get::<_, String>(0)?;
    let body = row.get::<_, String>(1)?;
    let signature = row.get::<_, String>(2)?;
    let digest = row.get::<_, String>(3)?;
    // A name can resolve to multiple declarations even within one file.
    // Keep the exact file digest until the caller selects a stable ID.
    if rows.next()?.is_some() {
        return Ok(());
    }
    if locus.stable_id.is_empty() {
        locus.stable_id = stable;
    }
    if locus.body_hash.is_empty() {
        locus.body_hash = body;
    }
    if locus.signature.is_empty() {
        locus.signature = signature;
    }
    if locus.file_digest.is_empty() {
        locus.file_digest = digest;
    }
    Ok(())
}

pub fn memory_hints(service: &MemoraService, ids: &[i64]) -> Result<Vec<RecallDrift>> {
    let mut out = Vec::new();
    for id in ids {
        let loci = service.loci(*id)?;
        if loci.is_empty() {
            continue;
        }
        let mut hints = Vec::new();
        for locus in loci {
            hints.push(detect_locus(service, &locus)?);
        }
        out.push(RecallDrift {
            memory_id: *id,
            hints,
        });
    }
    Ok(out)
}

pub fn detect_locus(service: &MemoraService, locus: &CodeLocus) -> Result<DriftHintView> {
    detect_locus_at(service.connection(), service.project(), locus)
}

pub fn detect_locus_at(
    db: &rusqlite::Connection,
    project: &str,
    locus: &CodeLocus,
) -> Result<DriftHintView> {
    #[cfg(feature = "code")]
    {
        let hint = memora_code::detect_drift(
            db,
            project,
            &memora_code::LocusRef {
                path: locus.path.clone(),
                stable_id: locus.stable_id.clone(),
                symbol_name: locus.symbol_name.clone(),
                body_hash: locus.body_hash.clone(),
                file_digest: locus.file_digest.clone(),
                signature: locus.signature.clone(),
            },
        )?;
        Ok(DriftHintView {
            path: hint.path,
            stable_id: hint.stable_id,
            symbol_name: hint.symbol_name,
            kind: hint.kind.as_str().into(),
            current_path: hint.current_path,
            current_name: hint.current_name,
        })
    }
    #[cfg(not(feature = "code"))]
    {
        let _ = db;
        Ok(file_only(project, locus))
    }
}

#[cfg(not(feature = "code"))]
fn file_only(project: &str, locus: &CodeLocus) -> DriftHintView {
    let path = std::path::Path::new(project).join(&locus.path);
    let kind = if path.is_file() {
        if locus.file_digest.is_empty() {
            "current"
        } else if let Ok(bytes) = std::fs::read(&path) {
            let digest = format!("v8:{}", blake3::hash(&bytes).to_hex());
            if digest_matches(&digest, &locus.file_digest) {
                "current"
            } else if !locus.stable_id.is_empty() || !locus.symbol_name.is_empty() {
                // Without a parser this build cannot tell a symbol edit from a
                // comment or unrelated function change in the same file.
                "unverifiable"
            } else {
                "body_changed"
            }
        } else {
            "unverifiable"
        }
    } else {
        "file_missing"
    };
    DriftHintView {
        path: locus.path.clone(),
        stable_id: locus.stable_id.clone(),
        symbol_name: locus.symbol_name.clone(),
        kind: kind.into(),
        current_path: None,
        current_name: None,
    }
}

fn normalize_digest(digest: &str) -> String {
    if digest.is_empty() || digest.starts_with("v7:") || digest.starts_with("v8:") {
        digest.to_owned()
    } else {
        format!("v8:{digest}")
    }
}

#[cfg(not(feature = "code"))]
fn digest_matches(live: &str, stored: &str) -> bool {
    live == stored
        || (!live.is_empty()
            && !stored.is_empty()
            && live.rsplit(':').next() == stored.rsplit(':').next())
}

pub fn knowledge_hints(
    service: &MemoraService,
    selected: &std::collections::BTreeSet<String>,
    now: i64,
) -> Result<Vec<KnowledgeDrift>> {
    let store = service.knowledge()?;
    let mut out = Vec::new();
    for id in selected {
        let Some(node) = store.node_at(id, now)? else {
            continue;
        };
        if !node.provenance.review_state.eligible() {
            continue;
        }
        if node.symbol_id.is_none() && node.path.is_none() {
            continue;
        }
        let locus = CodeLocus {
            path: node.path.clone().unwrap_or_default(),
            stable_id: node.symbol_id.clone().unwrap_or_default(),
            // Older extracts used the stable ID as the display name and
            // stored [short name, qualified name, stable ID] as aliases.
            symbol_name: match node.symbol_id.as_deref() {
                None => String::new(),
                Some(id) if id == node.name => node
                    .aliases
                    .iter()
                    .find(|alias| !alias.is_empty() && *alias != id)
                    .cloned()
                    .unwrap_or_default(),
                Some(_) => node.name.clone(),
            },
            body_hash: String::new(),
            file_digest: normalize_digest(&node.source_digest),
            signature: String::new(),
        };
        if locus.path.is_empty() && locus.stable_id.is_empty() {
            continue;
        }
        let mut locus = locus;
        let project_path = std::path::Path::new(service.project()).join(&locus.path);
        if project_path.is_dir() {
            let manifest = project_path.join("Cargo.toml");
            if manifest.is_file() {
                locus.path = format!("{}/Cargo.toml", locus.path.trim_end_matches('/'));
                locus.file_digest.clear();
            } else {
                continue;
            }
        }
        let hint = if locus.path.is_empty() {
            detect_symbol_only(service, &locus)?
        } else {
            detect_locus(service, &locus)?
        };
        if hint.kind != "current" {
            out.push(KnowledgeDrift {
                id: node.id,
                path: node.path,
                symbol_id: node.symbol_id,
                kind: hint.kind,
            });
        }
    }
    Ok(out)
}

fn detect_symbol_only(service: &MemoraService, locus: &CodeLocus) -> Result<DriftHintView> {
    #[cfg(feature = "code")]
    {
        let mut stmt = service.connection().prepare(
            "SELECT f.path FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND (s.stable_id=? OR s.qualified=? OR s.name=?) LIMIT 1",
        )?;
        let path: Option<String> = stmt
            .query_row(
                rusqlite::params![
                    service.project(),
                    locus.stable_id,
                    locus.symbol_name,
                    locus.symbol_name
                ],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(path) = path {
            let mut filled = locus.clone();
            filled.path = path;
            detect_locus(service, &filled)
        } else {
            Ok(DriftHintView {
                path: locus.path.clone(),
                stable_id: locus.stable_id.clone(),
                symbol_name: locus.symbol_name.clone(),
                kind: "symbol_deleted".into(),
                current_path: None,
                current_name: None,
            })
        }
    }
    #[cfg(not(feature = "code"))]
    {
        let _ = service;
        Ok(DriftHintView {
            path: locus.path.clone(),
            stable_id: locus.stable_id.clone(),
            symbol_name: locus.symbol_name.clone(),
            kind: "current".into(),
            current_path: None,
            current_name: None,
        })
    }
}

#[cfg(feature = "code")]
use rusqlite::OptionalExtension;
