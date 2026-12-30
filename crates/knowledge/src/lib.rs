//! Domain IR, provenance-bearing relations, deterministic extraction, and typed graph expansion.
//! Claims stay out of the memory table. Query assembly lives in `memora-context`.

mod adr;
pub mod boundaries;
mod discovery;
pub mod inference;
pub use discovery::{Candidate, Fact, Operation, operations};
mod docs;
mod domain;
mod extract;
mod graph;
mod store;

pub use adr::{markdown_adr_allows_source, markdown_adr_current};
pub use docs::is_doc_path as docs_path;
pub use domain::*;
pub use extract::build;
pub use graph::{Direction, Expansion, QueryMode, expand, expand_filtered, templates};
pub use store::{KnowledgeStore, ensure_schema};

use anyhow::Result;
use rusqlite::Connection;

pub fn open_store<'a>(db: &'a Connection, project: &'a str) -> Result<KnowledgeStore<'a>> {
    KnowledgeStore::new(db, project)
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_memory::{Kind, MemoryStore, Proposal, Review};
    use std::fs;

    fn write_project(root: &std::path::Path) {
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"ledger\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            root.join("README.md"),
            "# Payment retry\n\n`Ledger` records a charge.\n\n## Capability: payment retry\n\n`ledger` realizes payment retry through `retry_payment`.\n\n## How it works\n\n1. Accept a retry request\n2. Reuse the original idempotency key\n3. Persist the payment state\n\n## Rules\n\n- Retries must not double charge a payment\n- Pending records must not enter default recall\n- `ledger` records charges and retries payments.\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(
            root.join("docs/adr-0001-idempotency.md"),
            "# ADR 0001: reuse the original payment identity\n\nRetries reuse the original idempotency key so a timeout cannot charge twice.\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn retry_payment() {}\n#[cfg(test)]\nmod tests { #[test] fn retries_must_not_double_charge() { assert!(true); } }\n",
        )
        .unwrap();
    }

    #[test]
    fn long_reference_docs_do_not_exclude_accepted_decision_records() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir_all(root.join("docs/adr"))?;
        fs::write(
            root.join("README.md"),
            (0..220)
                .map(|n| format!("## Reference section {n}\n\nAPI reference.\n\n"))
                .collect::<String>(),
        )?;
        fs::write(
            root.join("docs/adr/001-event-journal.md"),
            "# Local event journal\n\n- **Status:** Accepted\n\n## Context and Problem Statement\n\nOperators lose auditability during failover.\n\n## Decision Outcome\n\nStore scheduling events in an append-only journal.\n",
        )?;
        fs::write(
            root.join("docs/adr/002-replacement.md"),
            "# Temporary caching\n\n## Status\n\nSuperseded by ADR 1\n\n## Decision\n\nUse a short-lived cache.\n",
        )?;
        let memory = MemoryStore::open(":memory:", root)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let hits = store.search("event journal scheduling", false, 10, 1)?;
        assert!(hits.iter().any(
            |n| n.path.as_deref() == Some("docs/adr/001-event-journal.md")
                && n.summary.contains("append-only journal")
        ));
        let problem = store.search("auditability failover", false, 10, 1)?;
        assert!(problem.iter().any(|node| {
            node.path.as_deref() == Some("docs/adr/001-event-journal.md")
                && node.summary.contains("append-only journal")
                && !node.summary.contains("failover")
                && !node.provenance.evidence.contains("failover")
        }));
        assert!(
            !store
                .nodes(false, 1)?
                .iter()
                .any(|n| n.path.as_deref() == Some("docs/adr/002-replacement.md"))
        );
        assert!(
            store
                .nodes(true, 1)?
                .iter()
                .any(|n| n.path.as_deref() == Some("README.md"))
        );
        Ok(())
    }

    #[test]
    fn markdown_adr_with_an_empty_final_section_does_not_stop_the_build() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir(root.join("adr"))?;
        fs::write(
            root.join("adr/002-cache.md"),
            "# Cache schedule\n\nStatus: Accepted\n\n## Decision\n\nFlush the schedule before replay.\n\n## Consequences\n",
        )?;
        let memory = MemoryStore::open(":memory:", root)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        assert!(
            store
                .nodes(false, 1)?
                .iter()
                .any(|n| n.kind == NodeKind::Decision)
        );
        Ok(())
    }

    #[test]
    fn structured_markdown_decisions_beyond_section_budget_are_revalidated() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir_all(root.join("docs/approach"))?;
        fs::write(
            root.join("README.md"),
            (0..220)
                .map(|n| format!("## Service reference {n}\n\nCommands explained.\n\n"))
                .collect::<String>(),
        )?;
        let active = "---\ntitle: 'Manifest publication'\nstatus: accepted\n---\n\n## Decision\n\nAttach the migration manifest to each release.\n";
        let path = "docs/approach/010.md";
        fs::write(root.join(path), active)?;
        fs::write(
            root.join("docs/approach/009.md"),
            active.replace("status: accepted", "status: superseded by 010"),
        )?;
        let memory = MemoryStore::open(":memory:", root)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let manifests = store.search("migration manifest publication", false, 10, 1)?;
        let decision = manifests.iter().find(|n| n.path.as_deref() == Some(path));
        let decision = decision.expect("decision outside the ordinary document budget");
        assert!(markdown_adr_current(root, decision));
        assert_eq!(decision.provenance.source, "doc:docs/approach/010.md:2");
        assert!(
            !manifests
                .iter()
                .any(|n| n.path.as_deref() == Some("docs/approach/009.md"))
        );
        fs::write(root.join(path), active.replace("accepted", "superseded"))?;
        assert!(!markdown_adr_current(root, decision));
        Ok(())
    }

    #[test]
    fn decision_lifecycle_controls_default_and_historical_search() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir_all(root.join("docs/adr"))?;
        let current = "docs/adr/002-current.md";
        let historical = "docs/adr/001-historical.md";
        let doc = |decision_status, delivery_status| {
            format!(
                "---\ndecision-status: {decision_status}\ndelivery-status: {delivery_status}\n---\n\n# Retry scheduling\n\n## Decision\n\nQueue retries.\n"
            )
        };
        fs::write(root.join(current), doc("accepted", "planned"))?;
        fs::write(root.join(historical), doc("deprecated", "shipped"))?;

        let memory = MemoryStore::open(":memory:", root)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let live = store.search("queue retries", false, 20, 1)?;
        assert!(
            live.iter()
                .any(|n| n.path.as_deref() == Some(current) && markdown_adr_current(root, n))
        );
        assert!(!live.iter().any(|n| n.path.as_deref() == Some(historical)));
        let history = store.search("queue retries", true, 20, 1)?;
        assert!(history.iter().any(|n| n.path.as_deref() == Some(historical)
            && n.provenance.review_state == ReviewState::Revoked
            && !markdown_adr_current(root, n)));
        Ok(())
    }

    #[test]
    fn partial_replacement_with_implemented_successor_hides_retired_clause() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir_all(root.join("docs/en/adr"))?;
        fs::write(
            root.join("docs/en/adr/0003-evidence-format.md"),
            "Status: accepted (2026-08-25)\n\n> Superseded in part by [ADR-0037](0037-ledger-durability-per-test.md): the per-event sync rule is replaced.\n\n## Decision\n\nOwn run.jsonl; fsync per event; UTF-8 with newline separators.\n",
        )?;
        fs::write(
            root.join("docs/en/adr/0037-ledger-durability-per-test.md"),
            "Status: implemented (engineering)\n\n## Decision\n\nFlush every event. Under default durability, fsync at test boundaries and failures.\n",
        )?;
        let memory = MemoryStore::open(":memory:", root)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let live = store.search("fsync default durability", false, 20, 1)?;
        assert!(live.iter().any(|node| {
            node.path.as_deref() == Some("docs/en/adr/0037-ledger-durability-per-test.md")
        }));
        assert!(
            !live.iter().any(|node| {
                node.path.as_deref() == Some("docs/en/adr/0003-evidence-format.md")
            })
        );
        let history = store.search("fsync per event UTF-8", true, 20, 1)?;
        assert!(history.iter().any(|node| {
            node.path.as_deref() == Some("docs/en/adr/0003-evidence-format.md")
                && node.provenance.review_state == ReviewState::Pending
        }));
        Ok(())
    }

    #[test]
    fn schema_extracts_real_project_sources_and_keeps_heuristics_pending() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let mut memory = MemoryStore::open(":memory:", dir.path())?;
        let id = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Retries reuse the original payment identity for ledger safety".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        memory.review(id, Review::Approve, "local", 2)?;
        {
            let store = KnowledgeStore::new(memory.connection(), memory.project())?;
            let report = build(&store, 3)?;
            assert!(report.nodes >= 4, "{report:?}");
            let nodes = store.nodes(true, 3)?;
            assert!(
                nodes
                    .iter()
                    .any(|n| n.kind == NodeKind::Component && n.name == "ledger")
            );
            assert!(nodes.iter().any(|n| n.kind == NodeKind::Rule));
            assert!(nodes.iter().any(|n| n.kind == NodeKind::Decision));
            assert!(nodes.iter().any(|n| n.kind == NodeKind::Workflow));
            let pending = store
                .relations(true, 3)?
                .into_iter()
                .filter(|r| r.provenance.review_state == ReviewState::Pending)
                .count();
            let approved_default = store.relations(false, 3)?;
            assert!(
                approved_default
                    .iter()
                    .all(|r| r.provenance.review_state == ReviewState::Approved)
            );
            if pending > 0 {
                let candidate = store
                    .relations(true, 3)?
                    .into_iter()
                    .find(|r| r.provenance.review_state == ReviewState::Pending)
                    .unwrap();
                store.review(&candidate.id, ReviewAction::Approve, "local", 4)?;
                assert_eq!(
                    store
                        .relation(&candidate.id)?
                        .unwrap()
                        .provenance
                        .review_state,
                    ReviewState::Approved
                );
            }
            let hits = store.search("retry", false, 8, 3)?;
            assert!(!hits.is_empty());
        }
        let expired = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Expired retry policy must not stay approved".into(),
                topic: None,
                valid_until: Some(10),
                replaces: None,
            },
            4,
        )?;
        memory.review(expired, Review::Approve, "local", 5)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 11)?;
        let expired_node = store
            .nodes(true, 11)?
            .into_iter()
            .find(|n| n.memory_id == Some(expired))
            .expect("expired decision extracted");
        assert_ne!(expired_node.provenance.review_state, ReviewState::Approved);
        assert!(
            store
                .search("Expired retry policy", false, 8, 11)?
                .iter()
                .all(|n| n.memory_id != Some(expired))
        );
        Ok(())
    }

    #[test]
    fn pending_nodes_cannot_bridge_default_expansion() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let memory = MemoryStore::open(":memory:", dir.path())?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let pending = store
            .nodes(true, 1)?
            .into_iter()
            .find(|n| n.provenance.review_state == ReviewState::Pending);
        if let Some(node) = pending {
            let expansion = expand(&store, &[node.id], &[], Direction::Both, 2, false, 1)?;
            assert!(expansion.nodes.is_empty());
        }
        Ok(())
    }

    #[test]
    fn generic_headings_stay_pending_design_intent() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let memory = MemoryStore::open(":memory:", dir.path())?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let heading = store
            .nodes(true, 1)?
            .into_iter()
            .find(|n| n.name == "Payment retry" && n.path.as_deref() == Some("README.md"))
            .expect("generic heading extracted");
        assert_ne!(heading.kind, NodeKind::Capability);
        assert_eq!(heading.provenance.review_state, ReviewState::Pending);
        assert_eq!(heading.provenance.modality, Modality::Intended);
        assert!(
            store
                .nodes(false, 1)?
                .iter()
                .all(|n| !(n.kind == NodeKind::Capability
                    && n.name == "Payment retry"
                    && n.provenance.review_state == ReviewState::Approved))
        );
        Ok(())
    }

    #[test]
    fn memory_that_expires_after_build_is_not_served_as_approved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let mut memory = MemoryStore::open(":memory:", dir.path())?;
        let id = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Temporary retry window stays current only until expiry".into(),
                topic: None,
                valid_until: Some(10),
                replaces: None,
            },
            1,
        )?;
        memory.review(id, Review::Approve, "local", 2)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 3)?;
        let live = store
            .search("Temporary retry window", false, 8, 4)?
            .into_iter()
            .find(|n| n.memory_id == Some(id))
            .expect("valid memory served at query time");
        assert_eq!(live.provenance.review_state, ReviewState::Approved);
        assert_eq!(live.provenance.modality, Modality::Approved);
        assert!(
            store
                .search("Temporary retry window", false, 8, 11)?
                .iter()
                .all(|n| n.memory_id != Some(id))
        );
        let expired = store
            .nodes(true, 11)?
            .into_iter()
            .find(|n| n.memory_id == Some(id))
            .expect("expired memory remains inspectable as a candidate");
        assert_ne!(expired.provenance.review_state, ReviewState::Approved);
        assert_ne!(
            expired.provenance.modality.grounding(),
            Grounding::VerifiedCurrent
        );
        Ok(())
    }

    #[test]
    fn knowledge_reads_decisions_through_memory_api_and_respects_review_gates() -> Result<()> {
        let sources = [include_str!("extract.rs"), include_str!("store.rs")];
        for source in sources {
            assert!(
                !source.contains("FROM memory") && !source.contains("FROM supported_memory"),
                "knowledge must read memories through memora-memory, not raw SQL"
            );
        }

        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let mut memory = MemoryStore::open(":memory:", dir.path())?;
        let pending = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Pending ledger retry identity stays a candidate".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        let approved = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Approved ledger retry identity enters default recall".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        memory.review(approved, Review::Approve, "local", 2)?;
        let rejected = memory.propose(
            "local",
            Proposal {
                kind: Kind::Constraint,
                content: "Rejected ledger constraint must not become an approved rule".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        memory.review(rejected, Review::Reject, "local", 2)?;
        let revoked = memory.propose(
            "local",
            Proposal {
                kind: Kind::Procedural,
                content: "Revoked ledger workflow must leave default knowledge recall".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        memory.review(revoked, Review::Approve, "local", 2)?;
        memory.review(revoked, Review::Revoke, "local", 3)?;

        let listed =
            memora_memory::knowledge_read::list_extractable(memory.connection(), memory.project())?;
        assert!(
            listed
                .iter()
                .any(|row| row.id == approved && row.approved_for_knowledge(4))
        );
        assert!(
            listed
                .iter()
                .any(|row| row.id == pending && !row.approved_for_knowledge(4))
        );
        assert!(
            listed
                .iter()
                .any(|row| row.id == rejected && !row.currently_valid(4))
        );
        assert!(
            listed
                .iter()
                .any(|row| row.id == revoked && !row.currently_valid(4))
        );

        {
            let store = KnowledgeStore::new(memory.connection(), memory.project())?;
            build(&store, 4)?;
            let nodes = store.nodes(true, 4)?;
            let pending_node = nodes
                .iter()
                .find(|n| n.memory_id == Some(pending))
                .expect("pending decision extracted as a candidate");
            assert_ne!(pending_node.provenance.review_state, ReviewState::Approved);
            let approved_node = nodes
                .iter()
                .find(|n| n.memory_id == Some(approved))
                .expect("approved decision extracted");
            assert_eq!(approved_node.provenance.review_state, ReviewState::Approved);
            let rejected_node = nodes
                .iter()
                .find(|n| n.memory_id == Some(rejected))
                .expect("rejected constraint remains inspectable");
            assert_ne!(rejected_node.provenance.review_state, ReviewState::Approved);
            let revoked_node = nodes
                .iter()
                .find(|n| n.memory_id == Some(revoked))
                .expect("revoked workflow remains inspectable");
            assert_ne!(revoked_node.provenance.review_state, ReviewState::Approved);

            let recalled = store.search("ledger retry identity", false, 8, 4)?;
            assert!(recalled.iter().any(|n| n.memory_id == Some(approved)));
            assert!(recalled.iter().all(|n| n.memory_id != Some(pending)));
            assert!(recalled.iter().all(|n| n.memory_id != Some(rejected)));
            assert!(
                store
                    .search("Revoked ledger workflow", false, 8, 4)?
                    .iter()
                    .all(|n| n.memory_id != Some(revoked))
            );
        }

        memory.review(approved, Review::Revoke, "local", 5)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        assert!(
            store
                .search("Approved ledger retry identity", false, 8, 6)?
                .iter()
                .all(|n| n.memory_id != Some(approved)),
            "revoking the source memory must drop the node from default recall"
        );
        Ok(())
    }

    #[test]
    fn capability_realized_by_reaches_implementation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let memory = MemoryStore::open(":memory:", dir.path())?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let capability = store
            .nodes(false, 1)?
            .into_iter()
            .find(|n| n.kind == NodeKind::Capability && n.name.contains("payment retry"))
            .expect("evidenced capability extracted");
        let expansion = expand(
            &store,
            std::slice::from_ref(&capability.id),
            &[RelationKind::RealizedBy],
            Direction::Out,
            2,
            false,
            1,
        )?;
        assert!(
            expansion.relations.iter().any(|r| {
                r.kind == RelationKind::RealizedBy
                    && r.from_id == capability.id
                    && r.provenance.review_state == ReviewState::Approved
            }),
            "{expansion:?}"
        );
        assert!(
            expansion
                .nodes
                .iter()
                .any(|n| n.kind == NodeKind::Component || n.kind == NodeKind::CodeSymbol)
        );
        Ok(())
    }

    #[test]
    fn non_adr_decision_docs_do_not_approve_rejected_or_context_headings() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("docs/design"))?;
        fs::write(
            root.join("docs/design/queue.md"),
            "# Queue storage\n\nStatus: Accepted\n\n## Context\n\nThe queue needs durable writes.\n\n## Decision\n\nUse PostgreSQL.\n\n## Rejected alternatives\n\nUse Redis.\n\n## Alternatives\n\nUse SQLite.\n",
        )?;
        let memory = MemoryStore::open(":memory:", root)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let nodes = store.nodes(true, 1)?;
        let decisions: Vec<_> = nodes
            .iter()
            .filter(|n| n.path.as_deref() == Some("docs/design/queue.md") && n.name == "Decision")
            .collect();
        assert!(
            decisions.iter().any(|n| n.kind == NodeKind::Decision
                && n.provenance.review_state == ReviewState::Approved),
            "{decisions:?}"
        );
        for heading in ["Context", "Rejected alternatives", "Alternatives"] {
            let matching: Vec<_> = nodes
                .iter()
                .filter(|n| n.path.as_deref() == Some("docs/design/queue.md") && n.name == heading)
                .collect();
            assert!(!matching.is_empty(), "{heading}");
            for node in matching {
                assert_ne!(node.kind, NodeKind::Decision, "{heading} {node:?}");
                assert_ne!(
                    node.provenance.review_state,
                    ReviewState::Approved,
                    "{heading} {node:?}"
                );
            }
        }
        assert!(
            nodes.iter().all(|n| {
                n.path.as_deref() != Some("docs/design/queue.md")
                    || n.kind != NodeKind::Decision
                    || n.provenance.review_state != ReviewState::Approved
                    || (!n.summary.contains("Use Redis") && !n.summary.contains("Use SQLite"))
            }),
            "{nodes:?}"
        );
        assert!(
            store
                .search("Use Redis", false, 8, 1)?
                .iter()
                .all(|n| !n.summary.contains("Use Redis")
                    || n.provenance.review_state != ReviewState::Approved)
        );
        Ok(())
    }

    #[test]
    fn extracted_adr_blocks_do_not_approve_rejected_or_context_sections() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir_all(root.join("adr"))?;
        fs::write(
            root.join("adr/0001-queue.txt"),
            "QUEUE STORAGE\n\nDECISION\n\nUse PostgreSQL.\n\nREJECTED ALTERNATIVES\n\nUse Redis.\n\nCONTEXT\n\nThe queue needs durable writes.\n\nALTERNATIVES\n\nUse SQLite.\n",
        )?;
        let memory = MemoryStore::open(":memory:", root)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let nodes = store.nodes(true, 1)?;
        let decisions: Vec<_> = nodes
            .iter()
            .filter(|n| n.path.as_deref() == Some("adr/0001-queue.txt") && n.name == "DECISION")
            .collect();
        assert!(
            decisions.iter().any(|n| n.kind == NodeKind::Decision
                && n.provenance.review_state == ReviewState::Approved),
            "{decisions:?}"
        );
        for heading in ["CONTEXT", "REJECTED ALTERNATIVES", "ALTERNATIVES"] {
            let matching: Vec<_> = nodes
                .iter()
                .filter(|n| n.path.as_deref() == Some("adr/0001-queue.txt") && n.name == heading)
                .collect();
            assert!(!matching.is_empty(), "{heading}");
            for node in matching {
                assert_ne!(node.kind, NodeKind::Decision, "{heading} {node:?}");
                assert_ne!(
                    node.provenance.review_state,
                    ReviewState::Approved,
                    "{heading} {node:?}"
                );
            }
        }
        assert!(
            nodes.iter().all(|n| {
                n.path.as_deref() != Some("adr/0001-queue.txt")
                    || n.kind != NodeKind::Decision
                    || n.provenance.review_state != ReviewState::Approved
                    || (!n.summary.contains("Use Redis") && !n.summary.contains("Use SQLite"))
            }),
            "{nodes:?}"
        );
        Ok(())
    }

    #[test]
    fn rebuild_promotes_memory_nodes_once_the_time_gate_opens() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let mut memory = MemoryStore::open(":memory:", dir.path())?;
        let id = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Future ledger retry identity waits for its gate".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        memory.review(id, Review::Approve, "local", 200)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 100)?;
        let pending = store
            .nodes(true, 100)?
            .into_iter()
            .find(|n| n.memory_id == Some(id))
            .expect("extracted before valid_from");
        assert_ne!(pending.provenance.review_state, ReviewState::Approved);
        build(&store, 200)?;
        let live = store
            .search("Future ledger retry identity", false, 8, 200)?
            .into_iter()
            .find(|n| n.memory_id == Some(id))
            .expect("gate opened");
        assert_eq!(live.provenance.review_state, ReviewState::Approved);
        Ok(())
    }

    #[test]
    fn rebuild_preserves_explicit_revocation_of_memory_nodes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        write_project(dir.path());
        let mut memory = MemoryStore::open(":memory:", dir.path())?;
        let id = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Revoked ledger retry identity stays revoked after rebuild".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        memory.review(id, Review::Approve, "local", 2)?;
        let rejected_id = memory.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Rejected ledger retry identity stays rejected after rebuild".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            3,
        )?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 5)?;
        let node = store
            .nodes(true, 5)?
            .into_iter()
            .find(|n| n.memory_id == Some(id))
            .expect("memory node");
        store.review(&node.id, crate::ReviewAction::Revoke, "local", 6)?;
        build(&store, 7)?;
        let rebuilt = store
            .nodes(true, 7)?
            .into_iter()
            .find(|n| n.memory_id == Some(id))
            .expect("rebuilt memory node");
        assert_eq!(rebuilt.provenance.review_state, ReviewState::Revoked);
        assert!(
            store
                .search("Revoked ledger retry identity", false, 8, 7)?
                .iter()
                .all(|n| n.memory_id != Some(id))
        );

        let rejected = store
            .nodes(true, 7)?
            .into_iter()
            .find(|n| n.memory_id == Some(rejected_id))
            .expect("pending memory node");
        assert_eq!(rejected.provenance.review_state, ReviewState::Pending);
        store.review(&rejected.id, crate::ReviewAction::Reject, "local", 8)?;
        build(&store, 9)?;
        let rebuilt_rejected = store
            .nodes(true, 9)?
            .into_iter()
            .find(|n| n.memory_id == Some(rejected_id))
            .expect("rebuilt rejected memory node");
        assert_eq!(
            rebuilt_rejected.provenance.review_state,
            ReviewState::Rejected
        );
        Ok(())
    }

    #[test]
    fn adr_fallback_requires_a_decision_section() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        fs::create_dir_all(root.join("docs/adr"))?;
        fs::write(
            root.join("README.md"),
            (0..220)
                .map(|n| format!("## Reference section {n}\n\nAPI reference.\n\n"))
                .collect::<String>(),
        )?;
        fs::write(
            root.join("docs/adr/003-context-only.md"),
            "# Context only journal\n\n- **Status:** Accepted\n\n## Context and Problem Statement\n\nOperators lose auditability during failover.\n",
        )?;
        let memory = MemoryStore::open(":memory:", root)?;
        let store = KnowledgeStore::new(memory.connection(), memory.project())?;
        build(&store, 1)?;
        let nodes = store.nodes(true, 1)?;
        assert!(
            nodes.iter().all(|n| {
                n.path.as_deref() != Some("docs/adr/003-context-only.md")
                    || n.kind != NodeKind::Decision
                    || n.provenance.review_state != ReviewState::Approved
            }),
            "{nodes:?}"
        );
        Ok(())
    }
}
