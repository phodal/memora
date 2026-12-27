//! Opt-in evidence orchestration. Source ranks remain local to their provider;
//! the only global comparison is a measured, diverse response budget.
use self::budget::BudgetAllocator;
use crate::retrieval::providers::{
    ApprovedMemoryProvider, ApprovedMemoryQuery, DomainEvidenceProvider, DomainEvidenceQuery,
    EvidenceProvider, HistoryEvidenceProvider, HistoryEvidenceQuery, content_digest as digest,
};
use crate::{MemoraService, TaskRequest, task};
use anyhow::{Context, Result, ensure};
use memora_code::{GitRepo, NavigationSession};
use memora_context::PackRequest;
use memora_knowledge::{Modality, Node, NodeKind, Origin};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashSet, VecDeque};
use std::path::{Component, Path};

mod budget;
mod forward;
mod review;
mod wire;

use memora_context::task::QueryPlan;
pub use memora_context::task::{ContextInput, EvidenceSource, TaskEvidenceOptions};
#[derive(Debug)]
struct ChangedDuringAssembly;
impl std::fmt::Display for ChangedDuringAssembly {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("stale context during final verification")
    }
}
#[derive(Clone, Copy)]
enum EvidenceFormat {
    ExpandedProbe,
    Compact,
    CompactLocations,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Anchor {
    Lines {
        start: usize,
        end: usize,
    },
    CodeEdge {
        line: usize,
        from: String,
        to: String,
        relation: String,
    },
    Bytes {
        ranges: Vec<memora_memory::passage::Passage>,
    },
    Document {
        locator: String,
    },
    Record,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
struct EvidenceRef {
    provider: EvidenceSource,
    record: String,
    revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
    anchor: Anchor,
}

#[derive(Clone, Serialize)]
struct Candidate {
    #[serde(rename = "ref")]
    reference: EvidenceRef,
    kind: String,
    provenance: &'static str,
    rank: usize,
    excerpt: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    handle: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum ProviderState {
    Available,
    NoMatch,
    BudgetLimited,
    Unverifiable,
    Unavailable,
}

#[derive(Clone, Serialize)]
struct Coverage {
    source: EvidenceSource,
    state: ProviderState,
    /// Lifecycle of the evidence emitted by this provider. This is kept at
    /// provider scope because individual candidates already carry their
    /// revision, digest and anchor in `EvidenceRef`.
    lifecycle: &'static str,
    /// Highest-level grounding represented by the provider. `mixed` means
    /// candidates can carry different modalities and must be inspected.
    grounding: &'static str,
    /// Whether the caller should independently inspect the returned source
    /// before treating it as a claim about the project.
    verification_required: bool,
    candidates: usize,
    selected: usize,
    deduplicated: usize,
    budget_omitted: usize,
    #[serde(skip_serializing_if = "is_zero")]
    ranked_unmaterialized_lines: usize,
    #[serde(skip_serializing_if = "is_zero")]
    filtered_unverifiable: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

struct ProviderResult {
    coverage: Coverage,
    items: VecDeque<Candidate>,
}

impl ProviderResult {
    fn new(source: EvidenceSource, result: Batch, ranked_unmaterialized_lines: usize) -> Self {
        // Error text may contain local paths or query material. Only emit the
        // provider identity and a distinct unavailable state.
        let (state, items, revision, rejected, ranked_unmaterialized_lines) = match result {
            Ok((items, revision, rejected)) => (
                if !items.is_empty() {
                    ProviderState::Available
                } else if ranked_unmaterialized_lines > 0 {
                    ProviderState::BudgetLimited
                } else if rejected > 0 {
                    ProviderState::Unverifiable
                } else {
                    ProviderState::NoMatch
                },
                items,
                revision,
                rejected,
                ranked_unmaterialized_lines,
            ),
            Err(_) => (ProviderState::Unavailable, Vec::new(), None, 0, 0),
        };
        Self {
            coverage: Coverage {
                source,
                state,
                lifecycle: match source {
                    EvidenceSource::History => "historical",
                    EvidenceSource::Code
                    | EvidenceSource::Knowledge
                    | EvidenceSource::ApprovedMemory => "current",
                },
                grounding: match source {
                    EvidenceSource::Code => "observed",
                    EvidenceSource::History => "observed",
                    EvidenceSource::ApprovedMemory => "approved",
                    EvidenceSource::Knowledge => "mixed",
                },
                verification_required: !matches!(source, EvidenceSource::ApprovedMemory),
                candidates: items.len() + rejected,
                selected: 0,
                deduplicated: 0,
                budget_omitted: 0,
                ranked_unmaterialized_lines,
                filtered_unverifiable: rejected,
                revision,
            },
            items: items.into(),
        }
    }
}

#[derive(Clone)]
pub struct ContextEnvelope {
    format: EvidenceFormat,
    workspace: String,
    head: Option<String>,
    intent: String,
    untrusted: bool,
    limit_bytes: usize,
    limit_tokens: Option<usize>,
    used_bytes: usize,
    providers: Vec<Coverage>,
    evidence: Vec<Candidate>,
    review: Option<review::ReviewScope>,
    protected_pairs: usize,
    conflicts: Vec<String>,
}

#[derive(Default, Serialize)]
struct CodeTrace {
    generated_files: usize,
    generated_intervals: usize,
    shortlisted_files: usize,
    ranked_lines: usize,
    materialized_lines: usize,
    materialized_intervals: usize,
    graph_intervals: usize,
}

fn evidence_trace_enabled() -> bool {
    std::env::var("MEMORA_TASK_EVIDENCE_TRACE").as_deref() == Ok("1")
}

fn write_trace(code: &Option<CodeTrace>, output: &ContextEnvelope, verification: &str) {
    use std::io::Write;
    let trace = json!({
        "schema": "memora.task-evidence-trace/v1",
        "code": code,
        "providers": output.providers.iter().map(|p| json!({
            "source":p.source,"state":p.state,"candidates":p.candidates,
            "selected":p.selected,"deduplicated":p.deduplicated,
            "budget_omitted":p.budget_omitted,"filtered_unverifiable":p.filtered_unverifiable,
            "ranked_unmaterialized_lines":p.ranked_unmaterialized_lines,
        })).collect::<Vec<_>>(),
        "used_bytes": output.used_bytes,
        "protected_pairs": output.protected_pairs,
        "verification": verification,
    });
    let _ = writeln!(std::io::stderr().lock(), "memora.task_evidence {trace}");
}

fn source_current(root: &Path, node: &Node, allowed: &HashSet<String>) -> bool {
    if node.memory_id.is_some() || node.provenance.origin == Origin::Memory {
        // This route never emits memory nodes, regardless of review state.
        return false;
    }
    let Some(path) = node.path.as_deref().filter(|p| allowed.contains(*p)) else {
        return false;
    };
    let relative = Path::new(path);
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return false;
    }
    let file = root.join(relative);
    if file.canonicalize().ok().as_deref() != Some(file.as_path())
        || !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= 4_194_304)
    {
        return false;
    }
    // These source families are compiled from raw text. Structured documents
    // that only carry a digest of extracted blocks are not asserted current.
    let raw_source = node.kind == NodeKind::CodeSymbol
        || node.provenance.source.starts_with("crate:")
        || node.provenance.source.starts_with("claim:")
        || relative
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"));
    if !raw_source {
        return false;
    }
    std::fs::read_to_string(file).is_ok_and(|text| {
        let hashed = blake3::hash(text.as_bytes()).to_hex();
        !memora_storage::sensitive(&text)
            && node.source_digest.rsplit(':').next() == Some(hashed.as_str())
            && memora_knowledge::markdown_adr_allows_source(path, &text)
    })
}

fn node_provenance(node: &Node) -> &'static str {
    match node.provenance.modality {
        Modality::Inferred | Modality::Hypothesis | Modality::Unknown => "needs_verification",
        _ if node.provenance.origin == Origin::ExplicitDeclaration => "declared",
        _ if node.memory_id.is_some() => "approved",
        _ => "extracted",
    }
}

type Batch = Result<(Vec<Candidate>, Option<String>, usize)>;

impl MemoraService {
    pub fn task_evidence(
        &self,
        request: TaskRequest<'_>,
        options: TaskEvidenceOptions<'_>,
        nav: &mut NavigationSession,
        now: i64,
        tokens: Option<usize>,
    ) -> Result<ContextEnvelope> {
        self.task_evidence_with_source_format(request, options, nav, now, tokens, false)
    }

    pub fn task_evidence_with_source_format(
        &self,
        request: TaskRequest<'_>,
        options: TaskEvidenceOptions<'_>,
        nav: &mut NavigationSession,
        now: i64,
        tokens: Option<usize>,
        locations_only: bool,
    ) -> Result<ContextEnvelope> {
        let format = if locations_only {
            EvidenceFormat::CompactLocations
        } else {
            EvidenceFormat::Compact
        };
        self.assemble_task(request, options, Some(nav), now, tokens, format)
    }

    /// Same plan and wire budget as delivery. The temporary navigation
    /// session and its handles are discarded, and no receipt is recorded.
    pub fn preview_task(
        &self,
        request: TaskRequest<'_>,
        options: TaskEvidenceOptions<'_>,
        now: i64,
        tokens: Option<usize>,
    ) -> Result<ContextEnvelope> {
        self.assemble_task(request, options, None, now, tokens, EvidenceFormat::Compact)
    }

    fn assemble_task(
        &self,
        request: TaskRequest<'_>,
        options: TaskEvidenceOptions<'_>,
        nav: Option<&mut NavigationSession>,
        now: i64,
        tokens: Option<usize>,
        format: EvidenceFormat,
    ) -> Result<ContextEnvelope> {
        let mut nav = nav;
        let first = self.assemble_once(request, options, nav.as_deref_mut(), now, tokens, format);
        match first {
            Err(error) if error.is::<ChangedDuringAssembly>() => {
                self.assemble_once(request, options, nav, now, tokens, format)
            }
            result => result,
        }
    }

    fn assemble_once(
        &self,
        request: TaskRequest<'_>,
        options: TaskEvidenceOptions<'_>,
        nav: Option<&mut NavigationSession>,
        now: i64,
        tokens: Option<usize>,
        format: EvidenceFormat,
    ) -> Result<ContextEnvelope> {
        let plan = QueryPlan::new(&request, &options, include_str!("../data/task-roles.tsv"))?;
        let budget = BudgetAllocator::new(request.budget, tokens)?;
        let optional_git = plan.sources == [ContextInput::ApprovedMemory]
            && options.expected_head.is_none()
            && options.review_base.is_none();
        let repository = if optional_git {
            GitRepo::optional(self.project())?
        } else {
            Some(GitRepo::open(self.project())?)
        };
        let repo = || repository.as_ref().context("Git working tree required");
        let head = repository
            .as_ref()
            .map(GitRepo::head)
            .transpose()?
            .flatten();
        if let Some(expected) = options.expected_head {
            ensure!(
                head.as_deref() == Some(expected),
                "stale task evidence: expected_head does not match HEAD"
            );
        }
        let engine = self.engine();
        let index = engine.code_index();
        let mut review = if let Some(base) = options.review_base {
            ensure!(
                [
                    EvidenceSource::Code,
                    EvidenceSource::History,
                    EvidenceSource::Knowledge
                ]
                .into_iter()
                .all(|source| plan.uses(source)),
                "review_base requires code, history and knowledge sources"
            );
            let head = options
                .expected_head
                .context("review_base requires expected_head")?;
            Some(review::ReviewPlan::prepare(repo()?, &index, base, head)?)
        } else {
            None
        };
        // Only a caller who opted into both sources can use Domain IR to
        // contribute code candidates. Its failure must not stop lexical code.
        let mut forward = if review.is_none()
            && matches!(plan.intent, "what" | "should")
            && plan.uses(EvidenceSource::Code)
            && plan.uses(EvidenceSource::Knowledge)
            && let Some(head) = &head
        {
            (|| {
                let store = self.knowledge()?;
                if store.revision()? == 0 {
                    return Ok(forward::Forward::default());
                }
                let mut request = PackRequest::new(plan.q);
                request.include_memory = false;
                request.include_code = false;
                let nodes = engine.domain_matches(&request, now)?;
                forward::discover(repo()?, &index, &store, head, nodes, now)
            })()
            .unwrap_or_default()
        } else {
            forward::Forward::default()
        };
        let mut output = ContextEnvelope {
            format,
            workspace: request.workspace.into(),
            head: head.clone(),
            intent: plan.intent.into(),
            untrusted: true,
            limit_bytes: budget.bytes,
            limit_tokens: budget.tokens,
            used_bytes: 0,
            providers: Vec::new(),
            evidence: Vec::new(),
            review: review.as_ref().map(|r| r.scope().clone()),
            protected_pairs: 0,
            conflicts: vec![],
        };
        let mut pending = NavigationSession::default();
        let mut files = Vec::new();
        let mut symbols = Vec::new();
        let mut memory_versions = Vec::new();

        let trace_enabled = evidence_trace_enabled();
        let mut trace = None;
        let mut code_unmaterialized = 0;
        let code: Batch = if plan.uses(EvidenceSource::Code) {
            (|| {
                let q = review.as_ref().map(|r| r.source_query(plan.q));
                let mut source = pending.prepare_source_task(
                    engine.code_index(),
                    q.as_deref().unwrap_or(plan.q),
                    plan.semantic,
                    |_, _| Ok(()),
                )?;
                ensure!(
                    source.head() == head.as_deref(),
                    "workspace changed during retrieval"
                );
                files.clone_from(&source.files);
                symbols.clone_from(&source.symbols);
                if let Some(review) = &review {
                    files.retain(|path| review.allowed_path(path));
                    symbols = review.symbols();
                }
                let (selection, lexical) =
                    budget.plan_code(&mut source, &output, plan.sources.len() == 1)?;
                let mut items = review
                    .as_mut()
                    .map(|r| r.code_items())
                    .unwrap_or_else(|| std::mem::take(&mut forward.code));
                if trace_enabled {
                    let (generated_files, generated_intervals, shortlisted_files, ranked_lines) =
                        source.source_counts();
                    trace = Some(CodeTrace {
                        generated_files,
                        generated_intervals,
                        shortlisted_files,
                        ranked_lines,
                        materialized_lines: selection.len(),
                        materialized_intervals: lexical.len(),
                        graph_intervals: items.len(),
                    });
                }
                if review.is_none() {
                    for item in &items {
                        if !files.contains(&item.reference.record) {
                            files.push(item.reference.record.clone());
                        }
                        if let Some(symbol) = item.excerpt["symbol"].as_str()
                            && !symbols.iter().any(|s| s == symbol)
                        {
                            symbols.push(symbol.into());
                        }
                    }
                }
                items.extend(lexical.into_iter().filter(|item| {
                    review
                        .as_ref()
                        .is_none_or(|r| r.allowed_path(&item.reference.record))
                }));
                for (i, item) in items.iter_mut().enumerate() {
                    item.rank = i + 1;
                }
                // Count positions in the ranked working-tree line sequence,
                // before candidate scope checks, dedup or shared packing.
                // No attempt to count undiscovered or unshortlisted source.
                code_unmaterialized = source.lines() - selection.len();
                source.issue(&mut pending, selection)?;
                Ok((items, head.clone(), 0))
            })()
        } else {
            Ok((vec![], None, 0))
        };

        let code_available = code.is_ok();
        let mut code = Some(code);
        let mut batches = Vec::new();
        for source in &plan.sources {
            let result = match source {
                EvidenceSource::Code => code.take().expect("distinct providers"),
                EvidenceSource::History => (|| {
                    let Some(head) = &head else {
                        return Ok((vec![], None, 0));
                    };
                    let commits = HistoryEvidenceProvider.retrieve(
                        self,
                        HistoryEvidenceQuery {
                            query: plan.q,
                            head,
                            semantic: plan.history_requested && plan.semantic,
                        },
                        now,
                    )?;
                    let mut items = review.as_ref().map(|r| r.history(head)).unwrap_or_default();
                    let lineage = task::history_hits(commits, plan.q, &files)
                        .into_iter()
                        .enumerate()
                        .map(|(rank, item)| {
                            let data = &item["history"];
                            let commit = data["commit"].as_str().context("missing commit")?;
                            Ok(Candidate {
                                reference: EvidenceRef {
                                    provider: *source,
                                    record: commit.into(),
                                    revision: commit.into(),
                                    digest: None,
                                    anchor: Anchor::Record,
                                },
                                kind: "commit".into(),
                                provenance: "git",
                                rank: rank + 1,
                                excerpt: data.clone(),
                                handle: None,
                            })
                        })
                        .collect::<Result<Vec<_>>>()?;
                    items.extend(lineage.into_iter().filter_map(|mut item| {
                        let Some(review) = &review else {
                            return Some(item);
                        };
                        let files = item.excerpt["files"].as_array_mut()?;
                        let before = files.len();
                        files
                            .retain(|f| f["path"].as_str().is_some_and(|p| review.allowed_path(p)));
                        if files.is_empty() {
                            return None;
                        }
                        if files.len() != before {
                            item.excerpt["partial"] = json!(true);
                        }
                        Some(item)
                    }));
                    for (i, item) in items.iter_mut().enumerate() {
                        item.rank = i + 1;
                    }
                    Ok((items, Some(head.clone()), 0))
                })(),
                EvidenceSource::ApprovedMemory => (|| {
                    let result = ApprovedMemoryProvider.retrieve(
                        self,
                        ApprovedMemoryQuery {
                            query: plan.q,
                            budget_bytes: budget.bytes,
                            files: &files,
                            symbols: &symbols,
                            load_strength: false,
                        },
                        now,
                    )?;
                    output.conflicts = result.conflicts;
                    let hits = result.hits;
                    let mut items = Vec::with_capacity(hits.len());
                    for hit in hits {
                        items.push(Candidate {
                            reference: EvidenceRef {
                                provider: *source,
                                record: hit.record.id.to_string(),
                                revision: hit.content_digest,
                                digest: None,
                                anchor: if hit.passages.is_empty() {
                                    Anchor::Record
                                } else {
                                    Anchor::Bytes {
                                        ranges: hit.passages,
                                    }
                                },
                            },
                            kind: "approved_memory".into(),
                            provenance: "approved",
                            rank: items.len() + 1,
                            excerpt: json!({"kind": hit.record.kind, "content": hit.content}),
                            handle: None,
                        });
                        memory_versions.push(hit.record);
                    }
                    Ok((items, None, 0))
                })(),
                EvidenceSource::Knowledge => (|| {
                    let store = self.knowledge()?;
                    let revision = store.revision()?;
                    ensure!(revision > 0, "Domain IR index has not been built");
                    let allowed = repo()?.evidence_paths()?;
                    let (nodes, relations, mut rejected) = match &review {
                        Some(review) => review.knowledge(repo()?, &store, now)?,
                        None => {
                            let mut nodes = std::mem::take(&mut forward.nodes);
                            let (_, matched) = DomainEvidenceProvider.retrieve(
                                self,
                                DomainEvidenceQuery {
                                    query: plan.q,
                                    include_code: plan.uses(EvidenceSource::Code),
                                    // Memory records use the approved-memory provider; do not
                                    // expose their content through the knowledge-only route.
                                    include_memory: false,
                                    symbols: &symbols,
                                    // Count source mismatches during task evidence verification.
                                    current_only: false,
                                },
                                now,
                            )?;
                            for node in matched {
                                if !nodes.iter().any(|existing| existing.id == node.id) {
                                    nodes.push(node);
                                }
                            }
                            // A failed Code provider cannot leave orphaned
                            // graph supplements under the knowledge source.
                            let edges = if code_available {
                                std::mem::take(&mut forward.relations)
                            } else {
                                vec![]
                            };
                            (nodes, edges, forward.filtered)
                        }
                    };
                    let mut items = Vec::new();
                    for node in nodes {
                        if !source_current(repo()?.root(), &node, &allowed)
                            || memora_storage::sensitive(&node.summary)
                        {
                            rejected += 1;
                            continue;
                        }
                        let provenance = node_provenance(&node);
                        items.push(Candidate {
                            reference: EvidenceRef {
                                provider: *source,
                                record: node.id.clone(),
                                revision: node.digest.clone(),
                                digest: Some(node.source_digest.clone()),
                                anchor: Anchor::Document {
                                    locator: node.provenance.source.clone(),
                                },
                            },
                            kind: node.kind.as_str().into(),
                            provenance,
                            rank: items.len() + 1,
                            excerpt: json!({"name":node.name, "statement":node.summary}),
                            handle: None,
                        });
                    }
                    items.extend(relations.into_iter().map(review::relation_candidate));
                    for (i, item) in items.iter_mut().enumerate() {
                        item.rank = i + 1;
                    }
                    Ok((items, Some(revision.to_string()), rejected))
                })(),
            };
            let unmaterialized = if *source == EvidenceSource::Code {
                code_unmaterialized
            } else {
                0
            };
            batches.push(ProviderResult::new(*source, result, unmaterialized));
        }

        budget.pack(&mut output, &mut batches)?;
        // Revalidate only references that survived the final shared budget.
        let handles = output
            .evidence
            .iter()
            .filter_map(|item| item.handle.clone())
            .collect();
        let verified = (|| -> Result<Vec<i64>> {
            if !output.evidence.iter().all(|item| item.handle.is_none()) {
                pending.verify_task_files(self.project(), &handles)?;
            }
            let mut saved_memories = Vec::new();
            for candidate in &output.evidence {
                if candidate.reference.provider == EvidenceSource::ApprovedMemory {
                    let record = memory_versions
                        .iter()
                        .find(|m| m.id.to_string() == candidate.reference.record)
                        .context("missing memory version")?;
                    ensure!(
                        self.matches_delivery(record.id, &record.content, now)?,
                        "approved memory changed during retrieval"
                    );
                    saved_memories.push(record.id);
                }
            }
            if output
                .evidence
                .iter()
                .any(|item| item.reference.provider == EvidenceSource::Knowledge)
            {
                let store = self.knowledge()?;
                let allowed = repo()?.evidence_paths()?;
                for candidate in output
                    .evidence
                    .iter()
                    .filter(|item| item.reference.provider == EvidenceSource::Knowledge)
                {
                    if candidate.kind == "relation" {
                        review::verify_relation(
                            repo()?,
                            &store,
                            candidate,
                            &allowed,
                            output.head.as_deref(),
                            now,
                        )?;
                        continue;
                    }
                    let node = store
                        .node_at(&candidate.reference.record, now)?
                        .filter(|node| node.provenance.review_state.eligible())
                        .context("Domain IR evidence changed during retrieval")?;
                    ensure!(
                        node.digest == candidate.reference.revision
                            && candidate.reference.digest.as_deref() == Some(&node.source_digest)
                            && source_current(repo()?.root(), &node, &allowed)
                            && (review.is_none()
                                || review::node_is_committed(
                                    repo()?,
                                    &node,
                                    output.head.as_deref()
                                )?),
                        "Domain IR evidence changed during retrieval"
                    );
                }
            }
            if review.is_some() {
                let head = output.head.as_deref().context("missing review HEAD")?;
                for item in output.evidence.iter().filter(|item| item.handle.is_some()) {
                    ensure!(
                        review::verify_excerpt(repo()?, head, item)?,
                        "review source does not match committed HEAD"
                    );
                }
                ensure!(
                    repo()?.tracked_checkout_clean()?,
                    "tracked checkout changed during review"
                );
            }
            for item in output
                .evidence
                .iter()
                .filter(|e| e.kind.starts_with("domain_linked_"))
            {
                let store = self.knowledge()?;
                let allowed = repo()?.evidence_paths()?;
                let support = forward
                    .support
                    .iter()
                    .find(|(key, _)| key == &item.reference)
                    .map(|(_, relation)| relation)
                    .context("missing evidence route")?;
                review::verify_relation(
                    repo()?,
                    &store,
                    support,
                    &allowed,
                    output.head.as_deref(),
                    now,
                )?;
            }
            ensure!(
                repository
                    .as_ref()
                    .map(GitRepo::head)
                    .transpose()?
                    .flatten()
                    == output.head,
                "workspace changed during retrieval"
            );
            Ok(saved_memories)
        })();
        if trace_enabled {
            write_trace(
                &trace,
                &output,
                if verified.is_ok() {
                    "passed"
                } else {
                    "rejected"
                },
            );
        }
        let saved_memories = verified.context(ChangedDuringAssembly)?;
        if let Some(nav) = nav {
            nav.adopt_task(pending, &handles);
            self.record_delivery(
                saved_memories,
                "memory.recall",
                output.head.as_deref(),
                plan.q,
                now,
            );
        }
        Ok(output)
    }
}

// Use verified excerpts only. Navigation handles are scoped to MCP sessions
// and do not belong in local chat prompts or their source list.
#[cfg(feature = "workbench")]
impl ContextEnvelope {
    pub(crate) fn chat_attachment(&self) -> Result<crate::chat::Attachment> {
        let mut attachment = crate::chat::Attachment::default();
        for item in &self.evidence {
            let r = &item.reference;
            let line = match r.provider {
                EvidenceSource::ApprovedMemory => {
                    let id: i64 = r.record.parse()?;
                    let content = item.excerpt["content"].as_str().context("缺少记忆内容")?;
                    attachment.ids.push(id);
                    format!("[#{id}] 已采纳 {content}")
                }
                provider => {
                    let name = match provider {
                        EvidenceSource::Code => "代码",
                        EvidenceSource::History => "提交",
                        _ => "知识",
                    };
                    let range = match r.anchor {
                        Anchor::Lines { start, end } => format!(":{start}-{end}"),
                        _ => String::new(),
                    };
                    let excerpt = item
                        .excerpt
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| item.excerpt.to_string());
                    format!("[{name} {}{range}] {excerpt}", r.record)
                }
            };
            attachment.text.push_str(&line);
            attachment.text.push('\n');
        }
        for coverage in &self.providers {
            if coverage.selected > 0 {
                continue;
            }
            let name = match coverage.source {
                EvidenceSource::Code => "代码",
                EvidenceSource::History => "提交",
                EvidenceSource::Knowledge => "知识",
                EvidenceSource::ApprovedMemory => "记忆",
            };
            let reason = match coverage.state {
                ProviderState::Unavailable => "来源不可用",
                ProviderState::Unverifiable => "来源无法核验",
                ProviderState::BudgetLimited => "预算不足",
                ProviderState::Available if coverage.budget_omitted > 0 => "预算不足",
                _ => "没有匹配项",
            };
            attachment.text.push_str(&format!("[{name}] {reason}\n"));
        }
        for notice in &self.conflicts {
            attachment.text.push_str(notice);
            attachment.text.push('\n');
        }
        ensure!(
            attachment.text.len() <= self.limit_bytes,
            "资料超过预算，请增加预算或减少来源"
        );
        Ok(attachment)
    }
}
