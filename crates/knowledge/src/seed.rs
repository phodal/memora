//! Hand-authored P0/P1 Domain IR for Memora's Memory Governance slice.
//!
//! The seed is intentionally explicit and evidence-bound. It is a reference
//! document for evaluating recovery and can be persisted with `KnowledgeStore`.

use crate::{
    BehaviorCandidate, ClaimCandidate, DomainIrDocument, DomainNodeCandidate, Epistemic,
    EvidenceAnchor, ReviewStatus,
};

fn node(id: &str, kind: &str, label: &str) -> DomainNodeCandidate {
    DomainNodeCandidate {
        id: id.into(),
        kind: kind.into(),
        label: Some(label.into()),
        epistemic: "observed".into(),
        evidence: Vec::new(),
    }
}

fn evidence(id: &str, path: &str, symbol: Option<&str>) -> EvidenceAnchor {
    EvidenceAnchor {
        id: id.into(),
        kind: "source".into(),
        path: path.into(),
        line_start: None,
        line_end: None,
        symbol: symbol.map(String::from),
        revision: None,
        digest: None,
        excerpt: None,
    }
}

fn claim(subject: &str, predicate: &str, object: &str, evidence: &[&str]) -> ClaimCandidate {
    ClaimCandidate {
        subject: subject.into(),
        predicate: predicate.into(),
        object: object.into(),
        epistemic: "observed".into(),
        confidence: Some(1.0),
        evidence: evidence.iter().map(|item| (*item).into()).collect(),
    }
}

struct BehaviorSpec<'a> {
    id: &'a str,
    kind: &'a str,
    operation: Option<&'a str>,
    subject: Option<&'a str>,
    from_state: Option<&'a str>,
    to_state: Option<&'a str>,
    state_kind: Option<&'a str>,
    condition: Option<&'a str>,
    guards: &'a [&'a str],
    effects: &'a [&'a str],
    implementation: &'a [&'a str],
    verification: &'a [&'a str],
    evidence: &'a [&'a str],
}

fn behavior(spec: BehaviorSpec<'_>) -> BehaviorCandidate {
    BehaviorCandidate {
        id: spec.id.into(),
        kind: spec.kind.into(),
        operation: spec.operation.map(String::from),
        subject: spec.subject.map(String::from),
        from_state: spec.from_state.map(String::from),
        to_state: spec.to_state.map(String::from),
        state_kind: spec.state_kind.map(String::from),
        condition: spec.condition.map(String::from),
        description: None,
        epistemic: "observed".into(),
        confidence: Some(1.0),
        guards: spec.guards.iter().map(|item| (*item).into()).collect(),
        effects: spec.effects.iter().map(|item| (*item).into()).collect(),
        implementation: spec
            .implementation
            .iter()
            .map(|item| (*item).into())
            .collect(),
        verification: spec
            .verification
            .iter()
            .map(|item| (*item).into())
            .collect(),
        evidence: spec.evidence.iter().map(|item| (*item).into()).collect(),
    }
}

/// A manually reviewed P0/P1 slice covering approval, replacement, reopening,
/// evidence support and derived stale state.
pub fn memory_governance() -> DomainIrDocument {
    let node_specs = [
        (
            "capability.memory_governance",
            "capability",
            "Memory Governance",
        ),
        ("concept.memory", "concept", "Memory"),
        ("concept.evidence", "concept", "Evidence"),
        ("concept.topic", "concept", "Topic"),
        ("operation.approve", "operation", "Approve"),
        ("operation.reject", "operation", "Reject"),
        ("operation.revoke", "operation", "Revoke"),
        ("operation.reopen", "operation", "Reopen"),
        ("state.pending", "state", "Pending"),
        ("state.active", "state", "Active"),
        ("state.rejected", "state", "Rejected"),
        ("state.revoked", "state", "Revoked"),
        ("state.superseded", "state", "Superseded"),
        ("state.stale", "state", "Stale"),
        ("state.expired", "state", "Expired"),
        (
            "rule.current_owner_matches",
            "rule",
            "Current topic owner matches replaces",
        ),
        (
            "rule.live_support_required",
            "rule",
            "Summary requires live support",
        ),
        (
            "rule.reopen_requires_no_active_peer",
            "rule",
            "Reopen requires no active peer",
        ),
        (
            "effect.supersede_old",
            "effect",
            "Supersede replaced memory",
        ),
        ("effect.audit", "effect", "Write audit record"),
        ("component.memory_domain", "component", "memory::domain"),
        ("component.memory_store", "component", "MemoryStore"),
        (
            "component.context_retrieval",
            "component",
            "Context retrieval",
        ),
        ("test.lifecycle", "test", "lifecycle tests"),
        ("test.reflection", "test", "reflection tests"),
        ("test.scan", "test", "scan tests"),
    ];
    let nodes = node_specs
        .into_iter()
        .map(|(id, kind, label)| node(id, kind, label))
        .collect();
    let evidence = vec![
        evidence(
            "ev.domain.transition",
            "crates/memory/src/domain.rs",
            Some("Memory::transition"),
        ),
        evidence(
            "ev.store.owner",
            "crates/memory/src/store.rs",
            Some("owner"),
        ),
        evidence(
            "ev.store.decide",
            "crates/memory/src/store.rs",
            Some("decide"),
        ),
        evidence(
            "ev.schema.supported",
            "crates/memory/src/sources.sql",
            Some("supported_memory"),
        ),
        evidence(
            "ev.context.active",
            "crates/memory/src/retrieval.rs",
            Some("blend"),
        ),
        evidence(
            "ev.test.lifecycle",
            "crates/memory/tests/lifecycle.rs",
            None,
        ),
        evidence(
            "ev.test.reflection",
            "crates/memory/src/reflection.rs",
            None,
        ),
        evidence("ev.test.scan", "tests/scan.rs", None),
    ];
    let claims = vec![
        claim(
            "operation.approve",
            "transitions_to",
            "state.active",
            &["ev.domain.transition"],
        ),
        claim(
            "operation.approve",
            "guards",
            "rule.current_owner_matches",
            &["ev.domain.transition", "ev.store.owner"],
        ),
        claim(
            "operation.approve",
            "produces",
            "effect.supersede_old",
            &["ev.store.decide"],
        ),
        claim(
            "operation.approve",
            "produces",
            "effect.audit",
            &["ev.store.decide"],
        ),
        claim(
            "operation.reject",
            "transitions_to",
            "state.rejected",
            &["ev.domain.transition"],
        ),
        claim(
            "operation.revoke",
            "transitions_to",
            "state.revoked",
            &["ev.domain.transition"],
        ),
        claim(
            "operation.reopen",
            "transitions_to",
            "state.pending",
            &["ev.domain.transition"],
        ),
        claim(
            "operation.reopen",
            "guards",
            "rule.reopen_requires_no_active_peer",
            &["ev.store.decide", "ev.test.reflection"],
        ),
        claim(
            "rule.live_support_required",
            "enforced_by",
            "component.memory_store",
            &["ev.schema.supported", "ev.store.decide"],
        ),
        claim(
            "component.context_retrieval",
            "enforced_by",
            "rule.live_support_required",
            &["ev.context.active"],
        ),
    ];
    let behaviors = vec![
        behavior(BehaviorSpec {
            id: "behavior.approve.pending_active",
            kind: "transition",
            operation: Some("operation.approve"),
            subject: Some("concept.memory"),
            from_state: Some("state.pending"),
            to_state: Some("state.active"),
            state_kind: Some("persisted"),
            condition: Some("current topic owner equals replaces"),
            guards: &["rule.current_owner_matches"],
            effects: &["effect.supersede_old", "effect.audit"],
            implementation: &["component.memory_domain", "component.memory_store"],
            verification: &["test.lifecycle"],
            evidence: &[
                "ev.domain.transition",
                "ev.store.owner",
                "ev.store.decide",
                "ev.test.lifecycle",
            ],
        }),
        behavior(BehaviorSpec {
            id: "behavior.reopen.to_pending",
            kind: "transition",
            operation: Some("operation.reopen"),
            subject: Some("concept.memory"),
            from_state: Some("state.rejected"),
            to_state: Some("state.pending"),
            state_kind: Some("persisted"),
            condition: Some("brief item exists and no competing active proposal remains"),
            guards: &["rule.reopen_requires_no_active_peer"],
            effects: &[],
            implementation: &["component.memory_domain", "component.memory_store"],
            verification: &["test.reflection"],
            evidence: &[
                "ev.domain.transition",
                "ev.store.decide",
                "ev.test.reflection",
            ],
        }),
        behavior(BehaviorSpec {
            id: "behavior.support.stale",
            kind: "rule",
            operation: None,
            subject: Some("concept.memory"),
            from_state: None,
            to_state: Some("state.stale"),
            state_kind: Some("derived"),
            condition: Some("active or pending memory has no live evidence or has missing support"),
            guards: &["rule.live_support_required"],
            effects: &[],
            implementation: &["component.memory_store", "component.context_retrieval"],
            verification: &["test.scan"],
            evidence: &["ev.schema.supported", "ev.context.active", "ev.test.scan"],
        }),
    ];
    DomainIrDocument {
        review_status: ReviewStatus::Accepted,
        nodes,
        claims,
        behaviors,
        evidence,
    }
}

/// Stable label for the seed's epistemic class, useful to callers building
/// review UIs without depending on enum internals.
pub fn seed_epistemic() -> Epistemic {
    Epistemic::Observed
}
