//! Memory, knowledge, graph, and pattern distillation MCP tool handlers.

use super::{Reply, Server, ToolProfile, schemas::*};
use crate::MemoraService;
use crate::{Proposal, State};
use anyhow::ensure;
use rmcp::{handler::server::wrapper::Parameters, tool, tool_router};

#[tool_router(router = memory_router, vis = "pub(super)")]
impl Server {
    #[tool(
        name = "knowledge.build",
        annotations(read_only_hint = false),
        description = "Extract Domain IR from this project's docs, crates, approved memories, and indexed symbols. Heuristic relations stay pending."
    )]
    fn knowledge_build(&self) -> Reply {
        self.call(|db: &mut MemoraService| {
            let report = if self.code.is_some() {
                db.knowledge_build(now())?
            } else {
                let report = crate::knowledge::build(&db.knowledge()?, now())?;
                db.graph_sync(now())?;
                report
            };
            Ok(report)
        })
    }

    #[tool(
        name = "knowledge.query",
        annotations(read_only_hint = true),
        description = "Search Domain IR nodes for the bound project. Pending candidates are omitted unless include_candidates is true."
    )]
    pub(super) fn knowledge_query(&self, Parameters(p): Parameters<KnowledgeQuery>) -> Reply {
        let limit = p.limit.unwrap_or(12).min(50);
        if self.profile == ToolProfile::Guided
            && let Some(key) = p.query.trim().strip_prefix("memory:")
        {
            return self.call(|db: &mut MemoraService| {
                ensure!(
                    !p.include_candidates,
                    "memory selectors only return approved nodes"
                );
                let id = match key {
                    "*" => None,
                    _ => Some(key.parse::<i64>().map_err(|_| {
                        anyhow::anyhow!("use memory:* or memory:<positive integer>")
                    })?),
                };
                let nodes = db.knowledge()?.memory_nodes(id, limit, now())?;
                Ok(nodes
                    .into_iter()
                    .map(|n| {
                        serde_json::json!({
                            "id": n.id, "memory_id": n.memory_id, "summary": n.summary,
                            "source": n.provenance.source, "aliases": n.aliases,
                        })
                    })
                    .collect::<Vec<_>>())
            });
        }
        self.call(|db: &mut MemoraService| {
            db.knowledge_query(&p.query, p.include_candidates, limit, now())
        })
    }

    #[tool(
        name = "knowledge.inspect",
        annotations(read_only_hint = true),
        description = "Inspect one Domain IR node or relation, including provenance and review history."
    )]
    pub(super) fn knowledge_inspect(&self, Parameters(p): Parameters<KnowledgeId>) -> Reply {
        self.call(|db: &mut MemoraService| db.knowledge_inspect(&p.id, now()))
    }

    #[tool(
        name = "knowledge.expand",
        annotations(read_only_hint = true),
        description = "Expand typed Domain IR relations from one node. Ineligible nodes cannot bridge the default graph."
    )]
    pub(super) fn knowledge_expand(&self, Parameters(p): Parameters<KnowledgeExpand>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let mode = match p.mode.as_deref() {
                Some(value) => crate::knowledge::QueryMode::parse(value)?,
                None => crate::knowledge::QueryMode::Auto,
            };
            db.knowledge_expand(&p.id, mode, p.include_candidates, now())
        })
    }

    #[tool(
        name = "knowledge.recall",
        annotations(read_only_hint = true),
        description = "Assemble a task-driven Context Pack with Domain IR paths, approved memory, optional code hits, coverage gaps, and grounding."
    )]
    pub(super) fn knowledge_recall(&self, Parameters(p): Parameters<KnowledgePack>) -> Reply {
        let mut request = crate::PackRequest::new(p.query);
        request.mode = p.mode;
        request.budget = p.budget;
        request.files = p.files;
        request.symbols = p.symbols;
        request.include_code = self.code.is_some();
        self.call(|db: &mut MemoraService| {
            ensure!(
                !p.include_candidates,
                "knowledge.recall only returns approved knowledge. Use knowledge.query for candidate inspection."
            );
            if p.compact {
                db.context_pack_with_format(&request, now(), memora_context::PackFormat::Compact)
                    .and_then(|pack| pack.compact_wire())
            } else {
                db.context_pack(&request, now())
                    .and_then(|pack| serde_json::to_value(pack).map_err(Into::into))
            }
        })
    }

    #[tool(
        name = "memory.search",
        annotations(read_only_hint = true),
        description = "Search current reviewed project memories by keyword. Excludes shared rules. For prior conventions, user preferences or guidance for a task, use memory.recall first."
    )]
    fn search(&self, Parameters(p): Parameters<Search>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.search(
                Some(&p.query),
                Some(State::Active),
                p.limit.unwrap_or(10).min(50),
                now(),
            )
        })
    }
    #[tool(
        name = "memory.list",
        annotations(read_only_hint = true),
        description = "List current reviewed memories in the bound project."
    )]
    pub(super) fn list(&self, Parameters(p): Parameters<List>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.search(
                None,
                Some(State::Active),
                p.limit.unwrap_or(10).min(50),
                now(),
            )
        })
    }
    #[tool(
        name = "memory.recall",
        annotations(read_only_hint = true),
        description = "Recall applicable conventions, preferences and approved decisions for a task. Includes user-authorized shared rules for this project and channel. Preserve the original task terms and language so explicitly scoped rules can match. Optionally pass relative files and exact symbols separately. shared_context references summaries already in text. No transcripts are returned. Budget is in UTF-8 bytes."
    )]
    fn recall(&self, Parameters(p): Parameters<Recall>) -> Reply {
        let mut request = crate::ContextRequest::new(p.task, p.budget.unwrap_or(4096).min(32768));
        request.files = p.files;
        request.symbols = p.symbols;
        self.call(|db: &mut MemoraService| {
            let (mut result, confirmed_miss) = db.recall_with_status(
                &request, crate::runtime::Channel::Mcp, p.shared, now(),
            )?;
            if self.recall_only && result.get("shared_context").is_some() {
                result["follow_up"] = serde_json::json!(
                    "Use these authorized records now. Stop searching for covered topics, including paraphrases. Only check a separate unanswered request once. Do not infer missing details."
                );
            } else if self.recall_only && request.budget >= 4096 && confirmed_miss {
                result["follow_up"] = serde_json::json!(
                    "No match for this lookup. Stop here for this topic. Do not retry with synonyms, parallel searches or files. Keep earlier evidence. Only check a distinct unanswered topic."
                );
            }
            Ok(result)
        })
    }

    #[tool(
        name = "memory.anchored",
        annotations(read_only_hint = true),
        description = "List approved memories and decisions anchored to a file path, stable_id, or symbol name."
    )]
    fn anchored(&self, Parameters(p): Parameters<AnchoredQuery>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.anchored(
                p.path.as_deref(),
                p.stable_id.as_deref(),
                p.symbol.as_deref(),
                true,
                now(),
            )
        })
    }
    #[tool(
        name = "memory.recommend_dependencies",
        annotations(read_only_hint = true),
        description = "Preview up to three resolved code dependencies for a memory locus or explicit entry. Suggestions are read-only and must be explicitly bound before recall uses them."
    )]
    pub(super) fn recommend_dependencies(
        &self,
        Parameters(p): Parameters<DependencyQuery>,
    ) -> Reply {
        self.call(|db: &mut MemoraService| {
            let limit = p.limit.unwrap_or(3).clamp(1, 3);
            match (p.id, p.path.as_deref()) {
                (Some(id), None) => db.recommend_memory_dependencies(id, limit),
                (None, Some(path)) => db.recommend_locus_dependencies(
                    path,
                    p.stable_id.as_deref(),
                    p.symbol.as_deref(),
                    limit,
                ),
                _ => Err(anyhow::anyhow!("provide exactly one of id or path")),
            }
        })
    }
    #[tool(
        name = "memory.bind_dependencies",
        annotations(read_only_hint = false),
        description = "Bind explicitly confirmed dependency loci to a memory. This is a human-confirmed write and immediately participates in recall-time drift checks."
    )]
    fn bind_dependencies(&self, Parameters(p): Parameters<BindDependencies>) -> Reply {
        self.call(|db: &mut MemoraService| {
            ensure!(!p.dependencies.is_empty(), "dependencies cannot be empty");
            for dependency in p.dependencies {
                db.bind_locus(
                    p.id,
                    &memora_memory::CodeLocus {
                        path: dependency.path,
                        stable_id: dependency.stable_id.unwrap_or_default(),
                        symbol_name: dependency.symbol.unwrap_or_default(),
                        body_hash: dependency.body_hash.unwrap_or_default(),
                        file_digest: dependency.file_digest.unwrap_or_default(),
                        signature: dependency.signature.unwrap_or_default(),
                    },
                )?;
            }
            Ok(db.loci(p.id)?)
        })
    }

    #[tool(
        name = "memory.verify",
        annotations(read_only_hint = true),
        description = "Verify evidence hashes, code loci, and store integrity. Does not change review state."
    )]
    fn verify(&self) -> Reply {
        self.call(|db: &mut MemoraService| db.verify_redacted("mcp", now()))
    }
    #[tool(
        name = "memory.lifecycle",
        annotations(read_only_hint = true),
        description = "Show confirmed-memory lifecycle health from vitality, code-locus drift, and conflict signals. Does not delete records."
    )]
    fn lifecycle(&self, Parameters(p): Parameters<LifecycleQuery>) -> Reply {
        self.call(|db: &mut MemoraService| db.lifecycle_status(p.id, now()))
    }
    #[tool(
        name = "memory.lifecycle_sweep",
        annotations(read_only_hint = false),
        description = "Queue drifted or critically stale confirmed memories for review. Repeated sweeps reuse pending items and never delete confirmed records."
    )]
    fn lifecycle_sweep(&self) -> Reply {
        self.call(|db: &mut MemoraService| db.lifecycle_sweep("mcp", now()))
    }
    #[tool(
        name = "memory.explain",
        annotations(read_only_hint = true),
        description = "Show current memory and contributing agent labels without paths or transcripts."
    )]
    fn explain(&self, Parameters(p): Parameters<Id>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let e = db
                .explain(p.id, now())
                .ok()
                .filter(|e| e.memory.state == State::Active)
                .ok_or_else(|| anyhow::anyhow!("unavailable"))?;
            let agents: std::collections::BTreeSet<_> = e
                .evidence
                .into_iter()
                .filter(|e| e.live)
                .map(|e| e.agent)
                .collect();
            let applicability = e.applicability.as_ref().map(|item| {
                let mut value = serde_json::to_value(item).unwrap_or(serde_json::Value::Null);
                redact_applicability(&mut value);
                value
            });
            Ok(serde_json::json!({
                "memory": e.memory,
                "scope": e.scope,
                "agents": agents,
                "applicability": applicability,
                "lifecycle": e.lifecycle.as_ref().map(|snapshot| serde_json::json!({
                    "health": snapshot.health,
                    "vitality": snapshot.vitality,
                    "drift": snapshot.drift,
                    "demotion": snapshot.demotion,
                    "reasons": snapshot.reasons,
                })),
            }))
        })
    }
    #[tool(
        name = "memory.store",
        annotations(read_only_hint = false),
        description = "Propose a memory. Human approval is required before recall."
    )]
    fn store(&self, Parameters(p): Parameters<ProposalInput>) -> Reply {
        self.call(|db: &mut MemoraService| {
            ensure!(p.replaces.is_none(), "use memory.supersede");
            db.propose(&self.actor, p.into(), now())
        })
    }
    #[tool(
        name = "memory.update",
        annotations(read_only_hint = false),
        description = "Propose a content revision while retaining kind, topic and expiry."
    )]
    fn update(&self, Parameters(p): Parameters<Update>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let t = now();
            let old = db.explain(p.id, t)?.memory;
            db.propose(
                &self.actor,
                Proposal {
                    content: p.content,
                    kind: old.kind,
                    topic: old.topic,
                    valid_until: old.valid_until,
                    replaces: Some(p.id),
                },
                t,
            )
        })
    }
    #[tool(
        name = "memory.supersede",
        annotations(read_only_hint = false),
        description = "Propose a replacement for an active memory using replaces. Approval required."
    )]
    fn supersede(&self, Parameters(p): Parameters<ProposalInput>) -> Reply {
        self.call(|db: &mut MemoraService| {
            ensure!(p.replaces.is_some(), "missing replaces");
            db.propose(&self.actor, p.into(), now())
        })
    }

    #[tool(
        name = "graph.backfill",
        annotations(read_only_hint = false),
        description = "Rebuild persisted cross-domain nodes and edges from memory loci, checkpoints, knowledge, and code co-change."
    )]
    fn graph_backfill(&self) -> Reply {
        self.call(|db: &mut MemoraService| db.graph_sync(now()))
    }

    #[tool(
        name = "graph.traverse",
        annotations(read_only_hint = true),
        description = "Walk the cross-domain graph from a typed node, stable_id, or path+name. Default depth 2, maximum 3. Set cross_repo to follow links into other registered projects."
    )]
    pub(super) fn graph_traverse(&self, Parameters(p): Parameters<GraphTraverse>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.graph_traverse(
                &crate::runtime::TraverseRequest {
                    kind: p.kind,
                    key: p.key,
                    stable_id: p.stable_id,
                    path: p.path,
                    name: p.name,
                    depth: p.depth,
                    node_kinds: p.node_kinds,
                    edge_kinds: p.edge_kinds,
                    limit: p.limit,
                    cross_repo: p.cross_repo,
                },
                now(),
            )
        })
    }

    #[tool(
        name = "graph.anchored",
        annotations(read_only_hint = true),
        description = "Reverse-lookup approved memories and decisions anchored to a symbol or file through memory_locus and the cross-domain graph."
    )]
    pub(super) fn graph_anchored(&self, Parameters(p): Parameters<AnchoredQuery>) -> Reply {
        self.call(|db: &mut MemoraService| {
            db.anchored(
                p.path.as_deref(),
                p.stable_id.as_deref(),
                p.symbol.as_deref(),
                true,
                now(),
            )
        })
    }

    #[tool(
        name = "patterns.distill",
        annotations(read_only_hint = false),
        description = "Distill recurring session and checkpoint patterns into pending memories. Candidates keep evidence links and never become confirmed without review."
    )]
    fn patterns_distill(&self) -> Reply {
        self.call(|db: &mut MemoraService| {
            let mut report = db.distill_patterns(now())?;
            memora_runtime::redact_pending_candidates(&mut report.candidates);
            Ok(report)
        })
    }

    #[tool(
        name = "patterns.list",
        annotations(read_only_hint = true),
        description = "List distilled pattern candidates with supporting sessions, checkpoints, and symbols. Pending content stays out of recall until review."
    )]
    pub(super) fn patterns_list(&self, Parameters(p): Parameters<DistillList>) -> Reply {
        self.call(|db: &mut MemoraService| {
            let mut candidates = db.distill_candidates(p.id, now())?;
            memora_runtime::redact_pending_candidates(&mut candidates);
            Ok(candidates)
        })
    }
}
