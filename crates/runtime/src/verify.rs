//! Four-state provenance verification and store integrity checks.
use crate::MemoraService;
use crate::drift::detect_locus;
use anyhow::Result;
use memora_memory::{Evidence, State};
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyState {
    Verified,
    Stale,
    Orphaned,
    UnverifiableHere,
}

impl VerifyState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Stale => "stale",
            Self::Orphaned => "orphaned",
            Self::UnverifiableHere => "unverifiable_here",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MemoryVerdict {
    pub id: i64,
    pub state: VerifyState,
    pub reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applicability: Option<memora_memory::MemoryApplicability>,
}

#[derive(Clone, Debug, Serialize)]
pub struct IntegrityReport {
    pub memory_count: i64,
    pub evidence_count: i64,
    pub support_count: i64,
    pub dangling_support: i64,
    pub orphan_evidence: i64,
    pub missing_memory_rows: i64,
    pub locus_count: i64,
    pub ok: bool,
    pub notes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct VerifyReport {
    pub verified: usize,
    pub stale: usize,
    pub orphaned: usize,
    pub unverifiable_here: usize,
    pub memories: Vec<MemoryVerdict>,
    pub integrity: IntegrityReport,
}

pub fn verify(service: &MemoraService, actor: &str, now: i64) -> Result<VerifyReport> {
    let integrity = integrity(service)?;
    let mut memories = Vec::new();
    let mut stmt = service
        .connection()
        .prepare("SELECT id FROM memory WHERE project=? AND state!='source' ORDER BY id")?;
    let ids = stmt
        .query_map([service.project()], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in ids {
        let verdict = verify_memory(service, id, now)?;
        service.record_audit(
            Some(id),
            actor,
            &format!("verify:{}", verdict.state.as_str()),
            now,
        )?;
        memories.push(verdict);
    }
    service.record_audit(
        None,
        actor,
        &format!(
            "verify:store integrity_ok={} dangling_support={} orphan_evidence={}",
            integrity.ok, integrity.dangling_support, integrity.orphan_evidence
        ),
        now,
    )?;
    let mut report = VerifyReport {
        verified: 0,
        stale: 0,
        orphaned: 0,
        unverifiable_here: 0,
        memories,
        integrity,
    };
    for item in &report.memories {
        match item.state {
            VerifyState::Verified => report.verified += 1,
            VerifyState::Stale => report.stale += 1,
            VerifyState::Orphaned => report.orphaned += 1,
            VerifyState::UnverifiableHere => report.unverifiable_here += 1,
        }
    }
    if !report.integrity.ok && report.orphaned == 0 {
        report.orphaned =
            (report.integrity.orphan_evidence + report.integrity.dangling_support).max(1) as usize;
        report.integrity.notes.push(
            "store integrity found missing or dangling records that would otherwise report 0 orphaned"
                .into(),
        );
    }
    Ok(report)
}

pub(crate) fn verify_memory(service: &MemoraService, id: i64, now: i64) -> Result<MemoryVerdict> {
    let explained = service.explain(id, now)?;
    let mut reasons = Vec::new();
    let live: Vec<&Evidence> = explained.evidence.iter().filter(|e| e.live).collect();
    let support_count = explained.observations.len();
    if live.is_empty() && support_count == 0 {
        reasons.push("no live evidence or support".into());
        return Ok(MemoryVerdict {
            id,
            state: VerifyState::Orphaned,
            reasons,
            applicability: Some(crate::applicability::evaluate(service, id, now)?),
        });
    }

    let mut saw_verified = false;
    let mut stale = explained.memory.state == memora_memory::State::Stale;
    if stale {
        reasons.push("memory support is stale".into());
    }
    let mut orphaned = false;
    let mut unverifiable = false;
    for evidence in &explained.evidence {
        if !evidence.live {
            continue;
        }
        let owner_content = evidence_owner_content(service, id, evidence, now)?;
        let checked = if evidence.agent == "distill" {
            check_distill_evidence(service, evidence)?
        } else {
            check_evidence(evidence, &owner_content)?
        };
        match checked {
            EvidenceCheck::Verified => saw_verified = true,
            EvidenceCheck::Stale(reason) => {
                stale = true;
                reasons.push(reason);
            }
            EvidenceCheck::Orphaned(reason) => {
                orphaned = true;
                reasons.push(reason);
            }
            EvidenceCheck::Unverifiable(reason) => {
                unverifiable = true;
                reasons.push(reason);
            }
        }
    }

    for observation in &explained.observations {
        let exists: bool = service.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM library_memory WHERE id=?)",
            [observation],
            |r| r.get(0),
        )?;
        if !exists {
            reasons.push(format!("dangling support {observation}"));
            return Ok(MemoryVerdict {
                id,
                state: VerifyState::Orphaned,
                reasons,
                applicability: Some(crate::applicability::evaluate(service, id, now)?),
            });
        }
        let observed = service.explain(*observation, now)?;
        if !observed.evidence.iter().any(|e| e.live) {
            orphaned = true;
            reasons.push(format!("support {observation} has no live evidence"));
        }
        if !matches!(
            observed.memory.state,
            State::Source | State::Active | State::Pending
        ) {
            stale = true;
            reasons.push(format!(
                "support {observation} is {:?}",
                observed.memory.state
            ));
        }
    }

    let loci = service.loci(id)?;
    if loci.is_empty() {
        reasons.push("applicability unchecked: no code locus was examined".into());
    }
    for locus in loci {
        let hint = detect_locus(service, &locus)?;
        if hint.kind == "file_missing" || hint.kind == "symbol_deleted" {
            orphaned = true;
            reasons.push(format!("locus {} {}", locus.path, hint.kind));
        } else if hint.kind == "unverifiable" {
            unverifiable = true;
            reasons.push(format!("locus {} {}", locus.path, hint.kind));
        } else if hint.kind != "current" {
            stale = true;
            reasons.push(format!("locus {} {}", locus.path, hint.kind));
        } else {
            saw_verified = true;
        }
    }

    let state = if orphaned && !saw_verified {
        VerifyState::Orphaned
    } else if stale || (orphaned && saw_verified) {
        VerifyState::Stale
    } else if saw_verified {
        VerifyState::Verified
    } else if unverifiable {
        VerifyState::UnverifiableHere
    } else {
        VerifyState::Orphaned
    };
    Ok(MemoryVerdict {
        id,
        state,
        reasons,
        applicability: Some(crate::applicability::evaluate(service, id, now)?),
    })
}

fn evidence_owner_content(
    service: &MemoraService,
    memory_id: i64,
    evidence: &Evidence,
    now: i64,
) -> Result<String> {
    let owner: Option<i64> = service
        .connection()
        .query_row(
            "SELECT memory_id FROM library_evidence e JOIN library_memory m ON m.id=e.memory_id
             WHERE agent=? AND path=? AND position=? AND hash=? AND m.project=?
             LIMIT 1",
            rusqlite::params![
                evidence.agent,
                evidence.path,
                evidence.position,
                evidence.hash,
                service.project()
            ],
            |r| r.get(0),
        )
        .optional()?;
    let owner = owner.unwrap_or(memory_id);
    Ok(service.explain(owner, now)?.memory.content)
}

enum EvidenceCheck {
    Verified,
    Stale(String),
    Orphaned(String),
    Unverifiable(String),
}

fn check_distill_evidence(service: &MemoraService, evidence: &Evidence) -> Result<EvidenceCheck> {
    let digest = blake3::hash(evidence.path.as_bytes()).to_hex().to_string();
    if digest != evidence.hash {
        return Ok(EvidenceCheck::Stale(
            "distill evidence hash does not match stored reference".into(),
        ));
    }
    let project = service.project();
    if let Some(checkpoint) = evidence.path.strip_prefix("checkpoint:") {
        let exists = service.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM work_checkpoint WHERE project=? AND id=?)",
            rusqlite::params![project, checkpoint],
            |row| row.get::<_, bool>(0),
        )?;
        return Ok(if exists {
            EvidenceCheck::Verified
        } else {
            EvidenceCheck::Orphaned("supporting checkpoint is missing".into())
        });
    }
    if let Some(session) = evidence.path.strip_prefix("session:") {
        return Ok(if session.is_empty() {
            EvidenceCheck::Orphaned("supporting session is missing".into())
        } else if session_resolves(service, session)? {
            EvidenceCheck::Verified
        } else {
            EvidenceCheck::Orphaned("supporting session is missing".into())
        });
    }
    if let Some(symbol) = evidence.path.strip_prefix("symbol:") {
        return Ok(if symbol.is_empty() {
            EvidenceCheck::Orphaned("supporting symbol is missing".into())
        } else if symbol_resolves(service, symbol, &evidence.position)? {
            EvidenceCheck::Verified
        } else {
            EvidenceCheck::Orphaned("supporting symbol is missing".into())
        });
    }
    if let Some(conflict) = evidence.path.strip_prefix("conflict:") {
        let Ok(other) = conflict.parse::<i64>() else {
            return Ok(EvidenceCheck::Orphaned(
                "conflict target is not a memory id".into(),
            ));
        };
        let exists = service.connection().query_row(
            "SELECT EXISTS(SELECT 1 FROM memory WHERE project=? AND id=?)",
            rusqlite::params![project, other],
            |row| row.get::<_, bool>(0),
        )?;
        return Ok(if exists {
            EvidenceCheck::Verified
        } else {
            EvidenceCheck::Orphaned("conflict target is missing".into())
        });
    }
    if evidence.path.starts_with("pattern:") {
        return Ok(EvidenceCheck::Verified);
    }
    Ok(EvidenceCheck::Unverifiable(
        "unrecognized distill evidence reference".into(),
    ))
}

fn session_resolves(service: &MemoraService, session: &str) -> Result<bool> {
    let db = service.connection();
    let project = service.project();
    if table_has(db, "work_checkpoint_slice")?
        && db
            .prepare(
                "SELECT 1 FROM work_checkpoint_slice
                 WHERE project=? AND session_id=? LIMIT 1",
            )?
            .exists(rusqlite::params![project, session])?
    {
        return Ok(true);
    }
    if db
        .prepare(
            "SELECT 1 FROM library_evidence e JOIN library_memory m ON m.id=e.memory_id
             WHERE m.project=? AND e.live=1 AND e.agent!='distill'
               AND (
                 e.path LIKE '%/' || ? OR e.path LIKE '%\\' || ?
                 OR e.path=? OR e.position=? OR e.position LIKE ? || ':%'
               )
             LIMIT 1",
        )?
        .exists(rusqlite::params![
            project, session, session, session, session, session
        ])?
    {
        return Ok(true);
    }
    if table_has(db, "graph_node")?
        && db
            .prepare(
                "SELECT 1 FROM graph_node
                 WHERE project=? AND kind='session' AND key=? LIMIT 1",
            )?
            .exists(rusqlite::params![project, session])?
    {
        return Ok(true);
    }
    if table_has(db, "handoff_session_ref")?
        && db
            .prepare(
                "SELECT 1 FROM handoff_session_ref
                 WHERE project=? AND (native_session_id=? OR imported_session_ref=? OR id=?)
                 LIMIT 1",
            )?
            .exists(rusqlite::params![project, session, session, session])?
    {
        return Ok(true);
    }
    if table_has(db, "session_handoff")?
        && db
            .prepare(
                "SELECT 1 FROM session_handoff
                 WHERE project=? AND (source_session_id=? OR successor_session_id=?)
                 LIMIT 1",
            )?
            .exists(rusqlite::params![project, session, session])?
    {
        return Ok(true);
    }
    Ok(false)
}

fn symbol_resolves(service: &MemoraService, symbol: &str, path: &str) -> Result<bool> {
    let db = service.connection();
    let project = service.project();
    if table_has(db, "code_symbol")? && table_has(db, "code_file")? {
        let found = db
            .prepare(
                "SELECT 1 FROM code_symbol s JOIN code_file f ON f.id=s.file
                 WHERE f.project=? AND (s.stable_id=? OR s.name=? OR s.qualified=?)
                 LIMIT 1",
            )?
            .exists(rusqlite::params![project, symbol, symbol, symbol])?;
        if found {
            return Ok(true);
        }
    }
    if table_has(db, "memory_locus")?
        && db
            .prepare(
                "SELECT 1 FROM memory_locus l JOIN memory m ON m.id=l.memory_id
                 WHERE m.project=? AND (
                   l.stable_id=? OR l.symbol_name=?
                   OR (l.path || '#' || l.symbol_name)=?
                   OR (l.stable_id='' AND l.symbol_name='' AND l.path=?)
                 )
                 LIMIT 1",
            )?
            .exists(rusqlite::params![project, symbol, symbol, symbol, symbol])?
    {
        return Ok(true);
    }
    if table_has(db, "work_checkpoint_change")?
        && db
            .prepare(
                "SELECT 1 FROM work_checkpoint_change
                 WHERE project=? AND (
                   ifnull(stable_id,'')=? OR ifnull(symbol_name,'')=?
                   OR (ifnull(stable_id,'')='' AND ifnull(symbol_name,'')='' AND path=?)
                 )
                 LIMIT 1",
            )?
            .exists(rusqlite::params![project, symbol, symbol, symbol])?
    {
        return Ok(true);
    }
    let _ = path;
    Ok(false)
}

fn table_has(db: &rusqlite::Connection, name: &str) -> Result<bool> {
    Ok(db
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name=?")?
        .exists([name])?)
}

fn check_evidence(evidence: &Evidence, content: &str) -> Result<EvidenceCheck> {
    if evidence.path == "proposal" {
        let digest = blake3::hash(content.as_bytes()).to_hex().to_string();
        if digest == evidence.hash {
            return Ok(EvidenceCheck::Verified);
        }
        return Ok(EvidenceCheck::Stale(
            "proposal content hash does not match stored evidence".into(),
        ));
    }
    let path = Path::new(&evidence.path);
    if !path.exists() {
        return Ok(EvidenceCheck::Orphaned(format!(
            "source {} is missing",
            evidence.path
        )));
    }
    match memora_memory::extract_evidence_text(&evidence.agent, path, &evidence.position) {
        Ok(Some(text)) => {
            let digest = blake3::hash(text.trim().as_bytes()).to_hex().to_string();
            let raw = blake3::hash(text.as_bytes()).to_hex().to_string();
            if digest == evidence.hash || raw == evidence.hash {
                Ok(EvidenceCheck::Verified)
            } else {
                Ok(EvidenceCheck::Stale(format!(
                    "extracted record hash drifted for {}",
                    evidence.path
                )))
            }
        }
        Ok(None) => {
            let bytes = match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(_) => {
                    return Ok(EvidenceCheck::Unverifiable(format!(
                        "source {} is not readable here",
                        evidence.path
                    )));
                }
            };
            if path.extension().is_some_and(|ext| ext == "zst") {
                return Ok(EvidenceCheck::Unverifiable(format!(
                    "could not re-extract compressed source {}",
                    evidence.path
                )));
            }
            if let Ok(text) = std::str::from_utf8(&bytes) {
                let digest = blake3::hash(content.as_bytes()).to_hex().to_string();
                if digest == evidence.hash && text.contains(content) {
                    return Ok(EvidenceCheck::Verified);
                }
                Ok(EvidenceCheck::Stale(format!(
                    "content hash drifted for {}",
                    evidence.path
                )))
            } else {
                Ok(EvidenceCheck::Unverifiable(format!(
                    "source {} is not UTF-8",
                    evidence.path
                )))
            }
        }
        Err(_) => Ok(EvidenceCheck::Unverifiable(format!(
            "source {} could not be re-extracted here",
            evidence.path
        ))),
    }
}

fn integrity(service: &MemoraService) -> Result<IntegrityReport> {
    let db = service.connection();
    let project = service.project();
    let memory_count: i64 = db.query_row(
        "SELECT count(*) FROM memory WHERE project=?",
        [project],
        |r| r.get(0),
    )?;
    let evidence_count: i64 = db.query_row(
        "SELECT count(*) FROM evidence e JOIN memory m ON m.id=e.memory_id WHERE m.project=?",
        [project],
        |r| r.get(0),
    )?;
    let support_count: i64 = db.query_row(
        "SELECT count(*) FROM library_support s JOIN memory m ON m.id=s.summary WHERE m.project=?",
        [project],
        |r| r.get(0),
    )?;
    let dangling_support: i64 = db.query_row(
        "SELECT count(*) FROM library_support s
         LEFT JOIN memory a ON a.id=s.summary
         LEFT JOIN library_memory b ON b.id=s.observation
         WHERE a.id IS NULL OR b.id IS NULL",
        [],
        |r| r.get(0),
    )?;
    let orphan_evidence: i64 = db.query_row(
        "SELECT count(*) FROM evidence e LEFT JOIN memory m ON m.id=e.memory_id WHERE m.id IS NULL",
        [],
        |r| r.get(0),
    )?;
    let missing_memory_rows: i64 = db.query_row(
        "SELECT count(*) FROM evidence e
         JOIN memory m ON m.id=e.memory_id
         WHERE m.project=? AND e.live=1 AND NOT EXISTS(SELECT 1 FROM memory x WHERE x.id=e.memory_id)",
        [project],
        |r| r.get(0),
    )?;
    let locus_count: i64 = db
        .query_row(
            "SELECT count(*) FROM memory_locus l JOIN memory m ON m.id=l.memory_id WHERE m.project=?",
            [project],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    let mut notes = Vec::new();
    if dangling_support > 0 {
        notes.push(format!("{dangling_support} dangling support rows"));
    }
    if orphan_evidence > 0 {
        notes.push(format!("{orphan_evidence} orphan evidence rows"));
    }
    if memory_count == 0 && evidence_count > 0 {
        notes.push("evidence exists without project memories".into());
    }
    let ok = dangling_support == 0 && orphan_evidence == 0 && missing_memory_rows == 0;
    Ok(IntegrityReport {
        memory_count,
        evidence_count,
        support_count,
        dangling_support,
        orphan_evidence,
        missing_memory_rows,
        locus_count,
        ok,
        notes,
    })
}
