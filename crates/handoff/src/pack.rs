use crate::domain::{
    CONTEXT_SCHEMA, ContextPack, ContextPackContent, PackBudget, PackCoverage, PackFreshness,
    PackRevision, PackSafety, canonical_digest, digest_bytes,
};
use crate::error::HandoffError;
use crate::source_read::SOURCE_OBSERVATIONS;
use anyhow::Result;
use serde_json::{Value, json};

pub fn seal_pack(
    mut content: ContextPackContent,
    byte_limit: usize,
) -> Result<(ContextPackContent, String, usize, bool)> {
    content.schema_version = CONTEXT_SCHEMA.into();
    content.safety = PackSafety {
        retrieved_content_is_untrusted: true,
        external_actions_authorized: false,
    };
    // Count the final digest and budget metadata in the wire size. The
    // fixed-length placeholder is replaced only after used_bytes converges.
    content.digest = digest_bytes(&[]);
    content.budget = PackBudget {
        limit_bytes: byte_limit,
        used_bytes: 0,
        truncated: false,
    };
    let (used, truncated) = apply_budget(&mut content, byte_limit)?;
    content.digest.clear();
    let digest = canonical_digest(&content)?;
    content.digest = digest.clone();
    Ok((content, digest, used, truncated))
}

pub fn verify_pack_digest(pack: &ContextPack) -> Result<()> {
    let mut content = pack.content.clone();
    content.digest.clear();
    let expected = canonical_digest(&content)?;
    if expected != pack.digest || pack.content.digest != pack.digest {
        anyhow::bail!("context pack digest mismatch");
    }
    Ok(())
}

fn apply_budget(content: &mut ContextPackContent, byte_limit: usize) -> Result<(usize, bool)> {
    loop {
        let used = serde_json::to_vec(content)?.len();
        if used != content.budget.used_bytes {
            content.budget.used_bytes = used;
            continue;
        }
        if used <= byte_limit {
            return Ok((used, content.budget.truncated));
        }
        content.budget.truncated = true;
        content.budget.used_bytes = 0;
        if pop_section(content, "code_context")
            || pop_section(content, "memory_context")
            || pop_section(content, "domain_context")
            || pop_section(content, "evidence")
            || pop_section(content, SOURCE_OBSERVATIONS)
            || pop_section(content, "decisions")
            || pop_section(content, "verification")
        {
            continue;
        }
        return Err(HandoffError::BudgetExceeded(
            "required task context exceeds the UTF-8 byte budget".into(),
        )
        .into());
    }
}

fn pop_section(content: &mut ContextPackContent, section: &str) -> bool {
    let popped = match section {
        "code_context" => content.code_context.pop().is_some(),
        "memory_context" => content
            .memory_context
            .pop()
            .map(|item| {
                content.evidence.retain(|e| {
                    e.kind != "memory"
                        || e.relation.as_deref() != Some("supports")
                        || e.locator["memory_id"] != item["memory_id"]
                });
            })
            .is_some(),
        "domain_context" => content
            .domain_context
            .pop()
            .map(|item| {
                if let Some(id) = item["source"]["memory_id"].as_i64() {
                    content.evidence.retain(|e| {
                        e.kind != "memory"
                            || e.relation.as_deref() != Some("enforces")
                            || e.locator["memory_id"] != id
                    });
                }
                if let Some(id) = item["id"].as_str() {
                    content
                        .evidence
                        .retain(|e| e.kind != "knowledge" || e.locator["domain_id"] != id);
                }
            })
            .is_some(),
        "evidence" => content.evidence.pop().is_some(),
        "decisions" => content.decisions.pop().is_some(),
        SOURCE_OBSERVATIONS => content.source_observations.pop().is_some(),
        "verification"
            if content
                .verification
                .last()
                .is_some_and(|item| item.get("reported_at_handoff").is_some()) =>
        {
            content.verification.pop().is_some()
        }
        _ => false,
    };
    if popped {
        if !content
            .coverage
            .omitted_by_budget
            .iter()
            .any(|item| item == section)
        {
            content.coverage.omitted_by_budget.push(section.into());
        }
        content.coverage.covered.retain(|item| item != section);
        if !content.coverage.missing.iter().any(|item| item == section) {
            content.coverage.missing.push(section.into());
        }
        true
    } else {
        false
    }
}

pub fn empty_content(handoff_id: &str, pack_id: &str, created_at: i64) -> ContextPackContent {
    ContextPackContent {
        schema_version: CONTEXT_SCHEMA.into(),
        id: pack_id.into(),
        handoff_id: handoff_id.into(),
        created_at,
        digest: String::new(),
        project: json!({ "project_ref": "project-local-ref" }),
        revision: PackRevision {
            base_commit: None,
            workspace_digest: None,
            code_index_revision: None,
            memory_watermark: None,
            knowledge_revision: None,
            capture_source: "caller_reported".into(),
        },
        task: json!({}),
        progress: json!({}),
        decisions: Vec::new(),
        domain_context: Vec::new(),
        code_context: Vec::new(),
        memory_context: Vec::new(),
        evidence: Vec::new(),
        verification: vec![json!({
            "name": "handoff checks",
            "status": "not_run",
            "execution_ref": null,
            "commit": null
        })],
        source_observations: Vec::new(),
        coverage: PackCoverage {
            requested: Vec::new(),
            covered: Vec::new(),
            missing: Vec::new(),
            omitted_by_budget: Vec::new(),
            pending_unreviewed_count: 0,
        },
        budget: PackBudget {
            limit_bytes: 0,
            used_bytes: 0,
            truncated: false,
        },
        safety: PackSafety {
            retrieved_content_is_untrusted: true,
            external_actions_authorized: false,
        },
        workspace: json!({ "capture_source": "caller_reported" }),
        warnings: Vec::new(),
        retrieval: json!({}),
    }
}

pub fn section_value(content: &ContextPackContent, section: &str) -> Result<Value> {
    Ok(match section {
        "all" => serde_json::to_value(content)?,
        "task" => content.task.clone(),
        "progress" => content.progress.clone(),
        "decisions" => serde_json::to_value(&content.decisions)?,
        "domain_context" => serde_json::to_value(&content.domain_context)?,
        "code_context" => serde_json::to_value(&content.code_context)?,
        "memory_context" => serde_json::to_value(&content.memory_context)?,
        "evidence" => serde_json::to_value(&content.evidence)?,
        "verification" => serde_json::to_value(&content.verification)?,
        SOURCE_OBSERVATIONS => serde_json::to_value(&content.source_observations)?,
        "coverage" => serde_json::to_value(&content.coverage)?,
        _ => anyhow::bail!("unknown context section"),
    })
}

pub fn freshness_from_sources(
    workspace_aligned: Option<bool>,
    memory_ok: bool,
    code_requested: bool,
    code_ok: bool,
    domain_requested: bool,
    domain_ok: bool,
) -> PackFreshness {
    if workspace_aligned == Some(false) {
        return PackFreshness::Stale;
    }
    if !memory_ok || (code_requested && !code_ok) || (domain_requested && !domain_ok) {
        return PackFreshness::Partial;
    }
    if workspace_aligned.is_none() {
        return PackFreshness::Partial;
    }
    PackFreshness::Current
}

pub fn payload_digest(payload: &Value) -> String {
    digest_bytes(&serde_json::to_vec(payload).unwrap_or_default())
}

pub fn encode_cursor(
    handoff_id: &str,
    pack_id: &str,
    digest: &str,
    section: &str,
    offset: usize,
) -> String {
    let raw = json!({
        "h": handoff_id,
        "p": pack_id,
        "d": digest,
        "s": section,
        "o": offset
    });
    hex_encode(&serde_json::to_vec(&raw).unwrap_or_default())
}

pub fn decode_cursor(
    cursor: &str,
    handoff_id: &str,
    pack_id: &str,
    digest: &str,
    section: &str,
) -> Result<usize> {
    let bytes = hex_decode(cursor).map_err(|_| anyhow::anyhow!("invalid context cursor"))?;
    let value: Value = serde_json::from_slice(&bytes)?;
    let matches = value.get("h").and_then(Value::as_str) == Some(handoff_id)
        && value.get("p").and_then(Value::as_str) == Some(pack_id)
        && value.get("d").and_then(Value::as_str) == Some(digest)
        && value.get("s").and_then(Value::as_str) == Some(section);
    if !matches {
        anyhow::bail!("invalid_argument: context cursor does not match this pack");
    }
    Ok(value.get("o").and_then(Value::as_u64).unwrap_or(0) as usize)
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_decode(input: &str) -> Result<Vec<u8>> {
    if !input.len().is_multiple_of(2) || !input.bytes().all(|b| b.is_ascii_hexdigit()) {
        anyhow::bail!("invalid cursor");
    }
    (0..input.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&input[index..index + 2], 16).map_err(Into::into))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source_read::{HistoricalSourceRead, SourceObservation};

    #[test]
    fn source_observations_can_be_omitted_without_hiding_the_coverage_gap() -> Result<()> {
        let mut content = empty_content("handoff", "pack", 1);
        content.task = json!({ "goal": "Finish the review" });
        content.progress = json!({ "next_steps": ["Review the changed implementation"] });
        content.coverage.requested.push(SOURCE_OBSERVATIONS.into());
        content.coverage.covered.push(SOURCE_OBSERVATIONS.into());
        content.source_observations.push(SourceObservation {
            reported_read: HistoricalSourceRead {
                read_ref: "tool-call".into(),
                source_commit: "a".repeat(40),
                path: "src/lib.rs".into(),
                start_line: 1,
                lines: vec!["x".repeat(1_000)],
            },
        });
        let (full, _, full_size, truncated) = seal_pack(content.clone(), 8_192)?;
        assert!(!truncated);
        let limit = full_size - 1;
        let (reduced, _, size, truncated) = seal_pack(content, limit)?;
        assert!(truncated);
        assert_eq!(size, serde_json::to_vec(&reduced)?.len());
        assert!(size <= limit);
        assert!(reduced.source_observations.is_empty());
        assert_eq!(reduced.coverage.requested, [SOURCE_OBSERVATIONS]);
        assert_eq!(reduced.coverage.missing, [SOURCE_OBSERVATIONS]);
        assert_eq!(reduced.coverage.omitted_by_budget, [SOURCE_OBSERVATIONS]);
        assert!(reduced.coverage.covered.is_empty());
        assert_eq!(reduced.task, full.task);
        assert_eq!(reduced.progress, full.progress);
        Ok(())
    }
}
