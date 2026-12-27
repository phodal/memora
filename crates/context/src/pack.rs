//! Task-driven Context Pack assembly across Domain IR, approved memory, and optional code hits.
use crate::{ContextEngine, ContextRequest};
use anyhow::{Result, ensure};
use memora_knowledge::{
    DEFAULT_BUDGET, Direction, Grounding, MAX_BUDGET, Modality, Node, NodeKind, PACK_SCHEMA,
    QueryMode, Relation, ReviewState, expand_filtered, templates,
};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path};

#[derive(Clone, Copy, Debug, Default)]
pub enum PackFormat {
    #[default]
    Full,
    Compact,
}

pub const COMPACT_PACK_SCHEMA: &str = "memora.context-pack-compact/v1";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackRequest {
    pub query: String,
    pub mode: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub symbols: Vec<String>,
    #[serde(default)]
    pub concepts: Vec<String>,
    pub budget: Option<usize>,
    #[serde(default)]
    pub include_candidates: bool,
    #[serde(default = "default_true")]
    pub include_memory: bool,
    #[serde(default = "default_true")]
    pub include_code: bool,
    #[serde(default = "default_true")]
    pub include_domain: bool,
}

fn default_true() -> bool {
    true
}

impl PackRequest {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            mode: None,
            files: Vec::new(),
            symbols: Vec::new(),
            concepts: Vec::new(),
            budget: None,
            include_candidates: false,
            include_memory: true,
            include_code: true,
            include_domain: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContextPack {
    pub schema_version: String,
    pub intent: String,
    pub query: String,
    pub scope: PackScope,
    pub findings: Vec<Finding>,
    pub paths: Vec<Vec<memora_knowledge::PathStep>>,
    pub domain_context: Vec<Finding>,
    pub code_context: Vec<CodeAnchor>,
    pub memory_context: Vec<MemoryAnchor>,
    pub evidence: Vec<EvidenceItem>,
    pub coverage: Coverage,
    pub grounding: GroundingBuckets,
    pub next_queries: Vec<String>,
    pub budget: Budget,
    pub safety: Safety,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drift: Vec<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackScope {
    pub project: String,
    pub knowledge_revision: i64,
    pub source_types: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub statement: String,
    pub modality: Modality,
    pub review_state: ReviewState,
    pub grounding: Grounding,
    pub source_refs: Vec<String>,
    pub retrieval_reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CodeAnchor {
    pub path: String,
    pub name: String,
    pub knowledge_id: Option<String>,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller: Option<CallSite>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callee: Option<CallSite>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallSite {
    pub path: String,
    pub name: String,
    /// Line in the caller where the call occurs.
    pub call_line: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryAnchor {
    pub id: i64,
    pub kind: String,
    pub content: String,
    /// Review approval is independent from claim confirmation and code applicability.
    #[serde(default = "active_review_state")]
    pub review_state: memora_memory::State,
    #[serde(default)]
    pub confirmation_state: memora_memory::ConfirmationState,
    #[serde(default)]
    pub applicability: memora_memory::MemoryApplicability,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub passages: Vec<memora_memory::passage::Passage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub provenance: Vec<MemoryProvenance>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drift: Vec<serde_json::Value>,
}

fn active_review_state() -> memora_memory::State {
    memora_memory::State::Active
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryProvenance {
    pub agent: String,
    pub path: String,
    pub position: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvidenceItem {
    pub source: String,
    pub excerpt: String,
    pub modality: Modality,
    pub grounding: Grounding,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Coverage {
    pub required: Vec<String>,
    pub covered: Vec<String>,
    pub gaps: Vec<Gap>,
    pub budget_truncated: bool,
    #[serde(default)]
    pub pending_unreviewed_count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Gap {
    pub facet: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GroundingBuckets {
    pub verified_current: Vec<String>,
    pub design_intent: Vec<String>,
    pub candidate: Vec<String>,
    pub missing: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Budget {
    pub limit_bytes: usize,
    pub used_bytes: usize,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Safety {
    pub retrieved_content_is_untrusted: bool,
    pub external_actions_authorized: bool,
}

impl ContextEngine<'_> {
    pub fn knowledge_store(&self) -> Result<memora_knowledge::KnowledgeStore<'_>> {
        memora_knowledge::open_store(self.db, self.project)
    }

    /// Shared, ranked domain seeds. Filter before expansion and preserve
    /// ranking when truncating rather than ordering by the hash of the id.
    pub fn domain_matches(&self, request: &PackRequest, now: i64) -> Result<Vec<Node>> {
        self.domain_matches_filtered(request, now, false)
    }

    /// Current-only domain seeds share the default search lifecycle filters.
    /// Stale Markdown ADRs are dropped before the 12-slot limit so they cannot
    /// crowd out live guidance.
    pub fn domain_matches_current(&self, request: &PackRequest, now: i64) -> Result<Vec<Node>> {
        self.domain_matches_filtered(request, now, true)
    }

    fn domain_matches_filtered(
        &self,
        request: &PackRequest,
        now: i64,
        current_only: bool,
    ) -> Result<Vec<Node>> {
        let store = self.knowledge_store()?;
        let root = Path::new(self.project);
        let mut hits = Vec::new();
        for q in std::iter::once(&request.query)
            .chain(&request.concepts)
            .chain(&request.symbols)
        {
            if q.trim().is_empty() {
                continue;
            }
            for node in store.search(q, request.include_candidates, 50, now)? {
                if (request.include_memory || node.memory_id.is_none())
                    && (request.include_code || node.kind != NodeKind::CodeSymbol)
                    && !hits.iter().any(|n: &Node| n.id == node.id)
                    && (!current_only || memora_knowledge::markdown_adr_current(root, &node))
                {
                    hits.push(node);
                }
            }
        }
        hits.sort_by_key(|n| !n.is_code_claim());
        hits.truncate(12);
        Ok(hits)
    }

    pub fn context_pack(&self, request: &PackRequest, now: i64) -> Result<ContextPack> {
        assemble_with_filter(self, request, now, |_| Ok(Vec::new()))
    }

    /// Assemble a Context Pack while withholding ineligible (e.g. stale
    /// code-bound) memory candidates before memory budget packing.
    pub fn context_pack_with_filter(
        &self,
        request: &PackRequest,
        now: i64,
        filter: impl FnOnce(&[i64]) -> Result<Vec<i64>>,
    ) -> Result<ContextPack> {
        self.context_pack_with_filter_and_format(request, now, PackFormat::Full, filter)
    }

    pub fn context_pack_with_filter_and_format(
        &self,
        request: &PackRequest,
        now: i64,
        format: PackFormat,
        filter: impl FnOnce(&[i64]) -> Result<Vec<i64>>,
    ) -> Result<ContextPack> {
        assemble_with_filter_and_format(self, request, now, format, filter)
    }
}

pub fn assemble_with_filter(
    engine: &ContextEngine<'_>,
    request: &PackRequest,
    now: i64,
    filter: impl FnOnce(&[i64]) -> Result<Vec<i64>>,
) -> Result<ContextPack> {
    assemble_with_filter_and_format(engine, request, now, PackFormat::Full, filter)
}

pub fn assemble_with_filter_and_format(
    engine: &ContextEngine<'_>,
    request: &PackRequest,
    now: i64,
    format: PackFormat,
    filter: impl FnOnce(&[i64]) -> Result<Vec<i64>>,
) -> Result<ContextPack> {
    ensure!(
        !request.query.trim().is_empty() && request.query.len() <= 4096,
        "invalid context pack query"
    );
    ensure!(
        request.files.len() + request.symbols.len() + request.concepts.len() <= 64,
        "too many pack anchors"
    );
    let budget = request
        .budget
        .unwrap_or(DEFAULT_BUDGET)
        .clamp(1, MAX_BUDGET);
    let mode = match request.mode.as_deref() {
        Some(value) => QueryMode::parse(value)?,
        None => QueryMode::detect(&request.query),
    };
    let store = engine.knowledge_store()?;
    let include_candidates = request.include_candidates;
    let mut source_types = Vec::new();
    if request.include_domain {
        source_types.push("knowledge".into());
    }
    if request.include_memory {
        source_types.push("approved_memory".into());
    }

    let mut seeds = Vec::new();
    if request.include_domain {
        seeds.extend(
            engine
                // Approved memory has its own passage selection and applicability gate.
                .domain_matches_current(
                    &PackRequest {
                        include_memory: false,
                        ..request.clone()
                    },
                    now,
                )?
                .into_iter()
                .map(|node| node.id),
        );
    }

    #[cfg_attr(not(feature = "code"), allow(unused_mut))]
    let mut code_context = Vec::new();
    #[cfg(feature = "code")]
    if request.include_code {
        source_types.push("code".into());
        use crate::evidence::{CodeEvidenceProvider, EvidenceProvider};
        let provider = CodeEvidenceProvider { semantic: true };
        if let Ok(results) = provider.retrieve(engine, &request.query, now) {
            // Only the primary hit can establish coverage. A secondary
            // hit may itself be a callee, with the primary as its caller.
            for hit in results.results.hits {
                let primary = code_context.is_empty()
                    && matches!(mode, QueryMode::Locate | QueryMode::Impact);
                let site = |loc: &memora_code::Location| {
                    Some(CallSite {
                        path: loc.path.clone(),
                        name: loc.name.clone(),
                        call_line: loc.call_line?,
                    })
                };
                let nodes = store
                    .by_path_and_name_at(&hit.location.path, &hit.location.name, now)
                    .unwrap_or_default();
                let knowledge_id = nodes
                    .iter()
                    .find(|n| {
                        request.include_domain
                            && n.kind == NodeKind::CodeSymbol
                            && (include_candidates || n.provenance.review_state.eligible())
                    })
                    .map(|n| n.id.clone());
                if let Some(id) = &knowledge_id {
                    seeds.push(id.clone());
                }
                code_context.push(CodeAnchor {
                    path: hit.location.path,
                    name: hit.location.name,
                    knowledge_id,
                    caller: hit.callers.first().filter(|_| primary).and_then(site),
                    callee: hit.callees.first().filter(|_| primary).and_then(site),
                    reason: "code search hit".into(),
                });
            }
        }
    }
    #[cfg(not(feature = "code"))]
    {
        let _ = now;
    }

    let mut seen = std::collections::HashSet::new();
    seeds.retain(|id| seen.insert(id.clone()));

    let mut expansion = if request.include_domain && !seeds.is_empty() {
        expand_filtered(
            &store,
            &seeds,
            templates(mode),
            Direction::Both,
            2,
            include_candidates,
            now,
            |node| {
                node.memory_id.is_none()
                    && (request.include_code || node.kind != NodeKind::CodeSymbol)
            },
        )?
    } else {
        memora_knowledge::Expansion {
            nodes: Vec::new(),
            relations: Vec::new(),
            paths: Vec::new(),
        }
    };

    // Preserve reviewed claims when the final byte budget trims the tail.
    expansion.nodes.sort_by_key(|n| !n.is_code_claim());
    let mut findings = Vec::new();
    for node in &expansion.nodes {
        findings.push(finding_from_node(
            node,
            "typed semantic expansion from the task anchors",
        ));
    }
    let mut memory_context = Vec::new();
    if request.include_memory {
        let mut recall = ContextRequest::new(&request.query, budget.min(4096));
        recall.files = request.files.clone();
        recall.symbols = request.symbols.clone();
        // Retrieval can remain best-effort, but an applicability check is a
        // separate contract: its failure must not masquerade as no memory.
        let mut filter_error = None;
        let trace = engine.inspect_with_filter(&recall, now, |ids| match filter(ids) {
            Ok(excluded) => Ok(excluded),
            Err(error) => {
                filter_error = Some(error);
                anyhow::bail!("memory applicability check failed")
            }
        });
        if let Some(error) = filter_error {
            return Err(error);
        }
        if let Ok(trace) = trace {
            let context = trace.context;
            for &id in &context.selected {
                if let Some(mut memory) = active_memory(engine, id, now)?
                    && let Some(content) = context.memory_content(id, &memory.content)
                {
                    memory.content = content;
                    memory.passages = context.passages_for(id).to_vec();
                    memory_context.push(memory);
                }
            }
        }
    }

    let mut pack = ContextPack {
        schema_version: PACK_SCHEMA.into(),
        intent: format!("{mode:?}").to_ascii_lowercase(),
        query: request.query.clone(),
        scope: PackScope {
            project: engine.project.into(),
            knowledge_revision: store.revision()?,
            source_types,
        },
        findings: findings.clone(),
        paths: expansion.paths.into_iter().take(6).collect(),
        domain_context: findings
            .iter()
            .filter(|f| f.kind != NodeKind::CodeSymbol.as_str())
            .cloned()
            .collect(),
        code_context,
        memory_context,
        evidence: evidence_from(&expansion.nodes, &expansion.relations),
        coverage: Coverage {
            required: mode
                .required_facets()
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            covered: Vec::new(),
            gaps: Vec::new(),
            budget_truncated: false,
            pending_unreviewed_count: pending_unreviewed_count(engine)?,
        },
        grounding: GroundingBuckets::default(),
        next_queries: Vec::new(),
        budget: Budget {
            limit_bytes: budget,
            used_bytes: 0,
            truncated: false,
        },
        safety: Safety {
            retrieved_content_is_untrusted: true,
            external_actions_authorized: false,
        },
        drift: Vec::new(),
    };
    classify_coverage(&mut pack, mode);
    let covered_before = pack.coverage.covered.clone();
    apply_budget(&mut pack, budget, format)?;
    classify_coverage(&mut pack, mode);
    if pack.budget.truncated {
        for facet in covered_before {
            if !pack.coverage.covered.contains(&facet)
                && let Some(gap) = pack.coverage.gaps.iter_mut().find(|g| g.facet == facet)
            {
                gap.reason = "omitted_by_budget".into();
            }
        }
        if !pack
            .coverage
            .gaps
            .iter()
            .any(|g| g.reason == "omitted_by_budget")
        {
            pack.coverage.gaps.push(Gap {
                facet: "budget".into(),
                reason: "omitted_by_budget".into(),
            });
        }
        pack.coverage.budget_truncated = true;
    }
    apply_budget(&mut pack, budget, format)?;

    ensure!(
        pack.budget.used_bytes <= budget,
        "context pack exceeds byte budget"
    );
    Ok(pack)
}

fn finding_from_node(node: &Node, reason: &str) -> Finding {
    Finding {
        id: node.id.clone(),
        kind: node.kind.as_str().into(),
        name: node.name.clone(),
        statement: node.summary.clone(),
        modality: node.provenance.modality,
        review_state: node.provenance.review_state,
        grounding: grounding_of(node),
        source_refs: vec![node.provenance.source.clone()],
        retrieval_reason: reason.into(),
    }
}

fn grounding_of(node: &Node) -> Grounding {
    if node.provenance.review_state != ReviewState::Approved {
        Grounding::Candidate
    } else {
        node.provenance.modality.grounding()
    }
}

fn evidence_from(nodes: &[Node], relations: &[Relation]) -> Vec<EvidenceItem> {
    let mut items = Vec::new();
    for node in nodes {
        items.push(EvidenceItem {
            source: node.provenance.source.clone(),
            excerpt: if node.is_code_claim() {
                node.provenance.evidence.clone()
            } else {
                node.summary.clone()
            },
            modality: node.provenance.modality,
            grounding: grounding_of(node),
        });
    }
    for relation in relations {
        items.push(EvidenceItem {
            source: relation.provenance.source.clone(),
            excerpt: relation.provenance.evidence.clone(),
            modality: relation.provenance.modality,
            grounding: if relation.provenance.review_state == ReviewState::Approved {
                relation.provenance.modality.grounding()
            } else {
                Grounding::Candidate
            },
        });
    }
    items
}

fn classify_coverage(pack: &mut ContextPack, mode: QueryMode) {
    pack.coverage.covered.clear();
    pack.coverage.gaps.clear();
    pack.grounding = GroundingBuckets::default();
    pack.next_queries.clear();
    for finding in &pack.findings {
        match finding.grounding {
            Grounding::VerifiedCurrent => pack.grounding.verified_current.push(finding.id.clone()),
            Grounding::DesignIntent => pack.grounding.design_intent.push(finding.id.clone()),
            Grounding::Candidate => pack.grounding.candidate.push(finding.id.clone()),
            Grounding::Missing => pack.grounding.missing.push(finding.id.clone()),
        }
    }
    for facet in mode.required_facets() {
        let covered = facet_covered(pack, facet);
        if covered {
            pack.coverage.covered.push((*facet).into());
        } else {
            let reason = if pack.scope.knowledge_revision == 0 {
                "not_indexed"
            } else {
                "not_found_within_scope"
            };
            pack.coverage.gaps.push(Gap {
                facet: (*facet).into(),
                reason: reason.into(),
            });
            pack.grounding.missing.push((*facet).into());
            pack.next_queries.push(format!("{} {}", pack.query, facet));
        }
    }
}

fn facet_covered(pack: &ContextPack, facet: &str) -> bool {
    match facet {
        "neighbors" => pack
            .code_context
            .iter()
            .any(|c| c.caller.is_some() || c.callee.is_some()),
        "consumers" => pack.code_context.iter().any(|c| c.caller.is_some()),
        "implementation" => {
            pack.findings
                .iter()
                .any(|f| f.kind == "code_symbol" || f.kind == "component")
                || !pack.code_context.is_empty()
        }
        "rules" => pack.findings.iter().any(|f| f.kind == "rule"),
        "rationale" => {
            pack.findings.iter().any(|f| f.kind == "decision") || !pack.memory_context.is_empty()
        }
        "workflow" | "workflows" => pack
            .findings
            .iter()
            .any(|f| f.kind == "workflow" || f.kind == "step"),
        "verification" => pack
            .findings
            .iter()
            .any(|f| f.kind == "code_symbol" && f.statement.contains(" test")),
        "capabilities" | "domain" => pack
            .findings
            .iter()
            .any(|f| f.kind == "capability" || f.kind == "concept"),
        "components" => pack.findings.iter().any(|f| f.kind == "component"),
        _ => false,
    }
}

impl ContextPack {
    /// Record withheld evidence before the caller reapplies the byte budget.
    pub fn note_memory_conflicts(&mut self, notices: Vec<String>) {
        self.coverage
            .gaps
            .extend(notices.into_iter().map(|reason| Gap {
                facet: "approved_memory".into(),
                reason,
            }));
    }

    /// Measure the compact JSON including the digits of used_bytes itself.
    pub fn measure_bytes(&mut self) -> Result<usize> {
        crate::evidence::measure_fixed_point(
            self,
            |p| p.budget.used_bytes,
            |p, n| p.budget.used_bytes = n,
        )?;
        Ok(self.budget.used_bytes)
    }

    /// Omit the derived domain subset and duplicate evidence for compact MCP delivery.
    pub fn compact_wire(&self) -> Result<serde_json::Value> {
        let mut wire = serde_json::to_value(self)?;
        let fields = wire
            .as_object_mut()
            .expect("ContextPack serializes an object");
        fields.remove("domain_context");
        fields.insert("schema_version".into(), COMPACT_PACK_SCHEMA.into());
        let evidence = fields
            .get_mut("evidence")
            .and_then(serde_json::Value::as_array_mut)
            .expect("ContextPack serializes evidence as an array");
        let mut keep = self.evidence.iter().map(
            |EvidenceItem {
                 source,
                 excerpt,
                 modality,
                 grounding,
             }| {
                source.starts_with("claim:")
                    || !self.findings.iter().any(|finding| {
                        finding.statement == *excerpt
                            && finding.modality == *modality
                            && finding.grounding == *grounding
                            && finding.source_refs.contains(source)
                    })
            },
        );
        evidence.retain(|_| keep.next().unwrap_or(true));
        for finding in fields
            .get_mut("findings")
            .and_then(serde_json::Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            if let Some(references) = finding["source_refs"].as_array_mut() {
                references.iter_mut().for_each(project_source_location);
            }
        }
        for item in fields
            .get_mut("evidence")
            .and_then(serde_json::Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            project_source_location(&mut item["source"]);
        }
        Ok(wire)
    }

    pub fn measure_wire_bytes(&mut self, format: PackFormat) -> Result<usize> {
        match format {
            PackFormat::Full => self.measure_bytes(),
            PackFormat::Compact => {
                let mut wire = self.compact_wire()?;
                let size = crate::evidence::measure_fixed_point(
                    &mut wire,
                    |w| w["budget"]["used_bytes"].as_u64().unwrap_or_default() as usize,
                    |w, n| w["budget"]["used_bytes"] = n.into(),
                )?
                .len();
                self.budget.used_bytes = size;
                Ok(size)
            }
        }
    }

    /// Prune grounding ids of findings truncation removed, and move
    /// facets that lost their only support from covered to gaps. Do not
    /// reclassify from scratch: post-assembly grounding adjustments
    /// (e.g. stale findings moved to missing) must survive.
    fn reconcile_metadata(&mut self) {
        let finding_ids: std::collections::BTreeSet<&str> =
            self.findings.iter().map(|f| f.id.as_str()).collect();
        let required: std::collections::BTreeSet<&str> =
            self.coverage.required.iter().map(String::as_str).collect();
        for bucket in [
            &mut self.grounding.verified_current,
            &mut self.grounding.design_intent,
            &mut self.grounding.candidate,
            &mut self.grounding.missing,
        ] {
            bucket.retain(|id| finding_ids.contains(id.as_str()) || required.contains(id.as_str()));
        }
        let lost: Vec<String> = self
            .coverage
            .covered
            .iter()
            .filter(|facet| !facet_covered(self, facet))
            .cloned()
            .collect();
        self.coverage.covered.retain(|facet| !lost.contains(facet));
        for facet in lost {
            if !self.coverage.gaps.iter().any(|g| g.facet == facet) {
                self.coverage.gaps.push(Gap {
                    facet,
                    reason: "omitted_by_budget".into(),
                });
            }
        }
        if !self
            .coverage
            .gaps
            .iter()
            .any(|g| g.reason == "omitted_by_budget")
        {
            self.coverage.gaps.push(Gap {
                facet: "budget".into(),
                reason: "omitted_by_budget".into(),
            });
        }
    }

    /// Re-apply the byte budget after post-assembly injection (applicability,
    /// drift hints). Injection must never turn a pack that could be truncated
    /// into a hard failure: drop drift hints first, then run the full
    /// truncation (which may drop memory anchors themselves), and keep
    /// used_bytes, coverage and grounding consistent with what remains.
    pub fn rebudget_after_injection(&mut self) -> Result<()> {
        self.rebudget_after_injection_with_format(PackFormat::Full)
    }

    pub fn rebudget_after_injection_with_format(&mut self, format: PackFormat) -> Result<()> {
        let budget = self.budget.limit_bytes;
        let mut size = self.measure_wire_bytes(format)?;
        if size <= budget {
            return Ok(());
        }
        self.budget.truncated = true;
        self.coverage.budget_truncated = true;
        while size > budget && !self.drift.is_empty() {
            self.drift.pop();
            size = self.measure_wire_bytes(format)?;
        }
        for index in (0..self.memory_context.len()).rev() {
            while size > budget && !self.memory_context[index].drift.is_empty() {
                self.memory_context[index].drift.pop();
                size = self.measure_wire_bytes(format)?;
            }
        }
        // Truncation and metadata reconciliation iterate to a fixed point:
        // adding an omitted_by_budget gap can itself push the pack back
        // over budget and force another content-removing pass, whose
        // removals must be reconciled again.
        loop {
            if size > budget {
                apply_budget(self, budget, format)?;
            }
            self.reconcile_metadata();
            let next = self.measure_wire_bytes(format)?;
            if next <= budget || next >= size && size <= budget {
                size = next;
                break;
            }
            if next > budget && next >= size {
                // No progress: metadata alone exceeds the budget.
                size = next;
                break;
            }
            size = next;
            if size <= budget {
                break;
            }
        }
        if size > budget {
            // Last resort for very small budgets: metadata yields before
            // the request fails.
            self.grounding = GroundingBuckets::default();
            // Do not silently turn withheld rules into absent evidence.
            self.coverage.gaps.retain(|gap| {
                gap.facet == "approved_memory" && gap.reason.starts_with("[conflict #")
            });
            self.coverage.covered.clear();
            self.next_queries.clear();
            size = self.measure_wire_bytes(format)?;
        }
        ensure!(size <= budget, "context pack exceeds byte budget");
        Ok(())
    }
}

fn project_source_location(reference: &mut serde_json::Value) {
    let Some((path, line)) = reference
        .as_str()
        .and_then(|text| text.strip_prefix("doc:"))
        .and_then(|text| text.rsplit_once(':'))
        .and_then(|(path, line)| Some((path, line.parse::<u32>().ok()?)))
    else {
        return;
    };
    let relative = Path::new(path);
    if line > 0
        && relative
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        && !path.contains([':', '\\'])
        && !path.chars().any(char::is_control)
        && relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        *reference = serde_json::json!({"path": path, "line": line});
    }
}

fn apply_budget(pack: &mut ContextPack, budget: usize, format: PackFormat) -> Result<()> {
    let mut size = pack.measure_wire_bytes(format)?;
    if size <= budget {
        if !pack.budget.truncated {
            pack.coverage.budget_truncated = false;
        }
        return Ok(());
    }
    pack.budget.truncated = true;
    pack.coverage.budget_truncated = true;
    for path in &mut pack.paths {
        for step in path {
            truncate_utf8(&mut step.evidence, 80);
        }
    }
    size = pack.measure_wire_bytes(format)?;
    // A reviewed rule and its evidence travel together. The rule evidence
    // comes first, followed by ordinary node and path excerpts.
    let protected = pack
        .findings
        .iter()
        .take_while(|f| f.source_refs.iter().any(|s| s.starts_with("claim:")))
        .count();
    while size > budget && pack.evidence.len() > protected {
        pack.evidence.pop();
        size = pack.measure_wire_bytes(format)?;
    }
    while size > budget && !pack.paths.is_empty() {
        pack.paths.pop();
        size = pack.measure_wire_bytes(format)?;
    }
    while size > budget && !pack.findings.is_empty() {
        if pack.findings.len() <= protected {
            pack.evidence.pop();
        }
        pack.findings.pop();
        pack.domain_context = pack
            .findings
            .iter()
            .filter(|f| f.kind != "code_symbol")
            .cloned()
            .collect();
        size = pack.measure_wire_bytes(format)?;
    }
    while size > budget && !pack.memory_context.is_empty() {
        pack.memory_context.pop();
        size = pack.measure_wire_bytes(format)?;
    }
    while size > budget && !pack.code_context.is_empty() {
        pack.code_context.pop();
        size = pack.measure_wire_bytes(format)?;
    }
    while size > budget && !pack.next_queries.is_empty() {
        pack.next_queries.pop();
        size = pack.measure_wire_bytes(format)?;
    }

    pack.budget.truncated = true;
    pack.coverage.budget_truncated = true;
    Ok(())
}

fn truncate_utf8(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
}

fn memory_provenance(engine: &ContextEngine<'_>, id: i64) -> Result<Vec<MemoryProvenance>> {
    let mut stmt = engine.db.prepare(
        "SELECT agent, path, position, role FROM support_evidence WHERE owner=?1 AND memory_id=?1 AND live=1
         AND EXISTS(SELECT 1 FROM memory WHERE id=?1 AND project=?2)
         ORDER BY agent, path, position",
    )?;
    let rows = stmt.query_map(rusqlite::params![id, engine.project], |r| {
        Ok(MemoryProvenance {
            agent: r.get(0)?,
            path: r.get(1)?,
            position: r.get(2)?,
            role: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn pending_unreviewed_count(engine: &ContextEngine<'_>) -> Result<usize> {
    let count: i64 = engine.db.query_row(
        "SELECT count(*) FROM memory WHERE project=? AND state='pending'",
        [engine.project],
        |r| r.get(0),
    )?;
    Ok(count as usize)
}

fn active_memory(engine: &ContextEngine<'_>, id: i64, now: i64) -> Result<Option<MemoryAnchor>> {
    let scope = memora_memory::repository::recall_scope(engine.db, engine.project)?;
    let mut stmt = engine.db.prepare(&format!(
        "{scope} SELECT id,kind,content FROM scoped WHERE id=?3 AND status='active'"
    ))?;
    let row = stmt.query_row(rusqlite::params![engine.project, now, id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    });
    match row {
        Ok((id, kind, content)) => Ok(Some(MemoryAnchor {
            id,
            kind,
            content,
            review_state: memora_memory::State::Active,
            confirmation_state: memora_memory::ConfirmationState::Unverified,
            applicability: memora_memory::MemoryApplicability::unchecked(id, "active"),
            passages: Vec::new(),
            provenance: memory_provenance(engine, id)?,
            drift: Vec::new(),
        })),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod memory_anchor_serde_tests {
    use super::*;

    #[test]
    fn old_memory_anchor_json_gets_safe_metadata_defaults() {
        let anchor: MemoryAnchor = serde_json::from_value(serde_json::json!({
            "id": 12,
            "kind": "decision",
            "content": "Keep the cache local"
        }))
        .unwrap();
        assert_eq!(anchor.review_state, memora_memory::State::Active);
        assert_eq!(
            anchor.confirmation_state,
            memora_memory::ConfirmationState::Unverified
        );
        assert_eq!(anchor.applicability.id, 0);
        assert_eq!(
            anchor.applicability.applicability,
            memora_memory::Applicability::Unchecked
        );
    }
    fn injected_pack(limit: usize, anchors: usize, content_len: usize) -> ContextPack {
        let memory_context: Vec<_> = (0..anchors)
            .map(|i| {
                serde_json::json!({
                    "id": i as i64 + 1,
                    "kind": "decision",
                    "content": "x".repeat(content_len),
                    "drift": [{"hint": "y".repeat(400)}]
                })
            })
            .collect();
        serde_json::from_value(serde_json::json!({
            "schema_version": "test",
            "intent": "explain",
            "query": "why",
            "scope": {"project": "p", "knowledge_revision": 1, "source_types": []},
            "findings": [],
            "paths": [],
            "domain_context": [],
            "code_context": [],
            "memory_context": memory_context,
            "evidence": [],
            "coverage": {
                "required": ["rationale"],
                "covered": ["rationale"],
                "gaps": [],
                "budget_truncated": false
            },
            "grounding": {"verified_current": [], "design_intent": [], "candidate": [], "missing": []},
            "next_queries": [],
            "budget": {"limit_bytes": limit, "used_bytes": 0, "truncated": false},
            "safety": {"retrieved_content_is_untrusted": true, "external_actions_authorized": false},
            "drift": [{"hint": "z".repeat(400)}]
        }))
        .unwrap()
    }

    #[test]
    fn last_resort_budget_keeps_conflict_ids_or_fails() {
        let mut pack = injected_pack(1024, 0, 0);
        pack.note_memory_conflicts(vec!["[conflict #12 / #49] Withheld pending review.".into()]);
        pack.coverage.gaps.push(Gap {
            facet: "other".into(),
            reason: "x".repeat(4096),
        });
        pack.rebudget_after_injection().unwrap();
        assert_eq!(pack.coverage.gaps.len(), 1);
        assert!(pack.coverage.gaps[0].reason.contains("#12 / #49"));
        assert!(pack.measure_bytes().unwrap() <= 1024);
        pack.budget.limit_bytes = 1;
        assert!(pack.rebudget_after_injection().is_err());
    }

    #[test]
    fn rebudget_after_injection_truncates_instead_of_failing() {
        // Many anchors with injected drift/applicability payloads push the
        // pack far past a tight budget: must truncate, not error.
        let mut pack = injected_pack(1500, 6, 600);
        pack.rebudget_after_injection().unwrap();
        assert!(pack.budget.used_bytes <= 1850, "{}", pack.budget.used_bytes);
        assert!(pack.budget.truncated);
        assert!(pack.coverage.budget_truncated);
        // used_bytes is the real serialized size, not a stale pre-injection value.
        assert_eq!(
            serde_json::to_string(&pack).unwrap().len(),
            pack.budget.used_bytes
        );
        if pack.memory_context.is_empty() {
            assert!(!pack.coverage.covered.contains(&"rationale".to_string()));
            assert!(
                pack.coverage
                    .gaps
                    .iter()
                    .any(|g| g.reason == "omitted_by_budget")
            );
        }
    }

    #[test]
    fn rebudget_after_injection_drops_drift_before_memory() {
        let mut pack = injected_pack(1850, 1, 300);
        pack.rebudget_after_injection().unwrap();
        assert!(pack.budget.used_bytes <= 1850);
        assert_eq!(pack.memory_context.len(), 1);
        // Drift hints yield before the memory anchor itself.
        assert!(pack.drift.is_empty() || pack.memory_context[0].drift.is_empty());
        assert!(pack.coverage.covered.contains(&"rationale".to_string()));
    }

    #[test]
    fn compact_rebudget_truncates_content_instead_of_failing() {
        let mut pack = injected_pack(1500, 6, 600);
        pack.rebudget_after_injection_with_format(PackFormat::Compact)
            .unwrap();
        assert!(pack.budget.used_bytes <= 1500, "{}", pack.budget.used_bytes);
        assert!(pack.budget.truncated);
        assert!(pack.coverage.budget_truncated);
    }
}
