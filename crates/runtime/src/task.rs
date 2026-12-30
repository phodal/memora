//! Evidence for a single task, under compact JSON byte and token limits.
use crate::MemoraService;
use crate::retrieval::{
    budget::BudgetLimits,
    providers::{
        ApprovedMemoryProvider, ApprovedMemoryQuery, EvidenceProvider, SessionEvidenceProvider,
        SessionEvidenceQuery,
    },
};
use anyhow::{Context, Result, ensure};
use memora_code::{Compact, Lineage, NavigationSession, TaskPlan, token_count};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

pub use memora_context::task::TaskRequest;
pub(crate) fn intent(hint: &str, q: &str) -> Result<memora_context::task::TaskIntent> {
    memora_context::task::intent(hint, q, include_str!("../data/task-roles.tsv"))
}
#[derive(Serialize, Debug)]
pub struct TaskContext {
    pub workspace: String,
    pub head: Option<String>,
    pub intent: String,
    pub untrusted: bool,
    pub history_semantic: bool,
    pub limit_bytes: usize,
    pub used_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_tokens: Option<usize>,
    pub omitted_lines: usize,
    pub omitted: usize,
    /// "evidence" | "none" | "undetermined" (abstention cleared source
    /// hits). Lets hosts distinguish no/weak relevance from real evidence
    /// instead of treating every non-empty pack as equally grounded.
    pub coverage: String,
    pub evidence: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub shared_context: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
}

pub(crate) fn history_hits(commits: Vec<Lineage>, q: &str, files: &[String]) -> Vec<Value> {
    Lineage::ranked(commits, q, files)
        .into_iter()
        .map(|c| json!({"source":"commit","history":c}))
        .collect()
}

// Return the longest ranked file prefix that fits. A commit must retain
// at least one verified file. Keep the original intact for later backfill.
fn fit_record(
    item: &Value,
    bytes: usize,
    tokens: Option<usize>,
) -> Result<Option<(Value, usize, usize)>> {
    let mut record = item.clone();
    loop {
        let wire = serde_json::to_string(&record)?;
        if wire.len() <= bytes {
            let cost = tokens.map_or(0, |_| token_count(&wire));
            if tokens.is_none_or(|n| cost <= n) {
                return Ok(Some((record, wire.len(), cost)));
            }
        }
        if !shorten_history(&mut record) {
            return Ok(None);
        }
    }
}

fn shorten_history(record: &mut Value) -> bool {
    let Some(history) = record.get_mut("history") else {
        return false;
    };
    let Some(files) = history.get_mut("files").and_then(Value::as_array_mut) else {
        return false;
    };
    if files.len() <= 1 {
        return false;
    }
    files.pop();
    history["partial"] = json!(true);
    true
}

impl TaskContext {
    fn limits(&self) -> BudgetLimits {
        BudgetLimits {
            bytes: self.limit_bytes,
            tokens: self.limit_tokens,
        }
    }
    fn measure(&mut self) -> Result<usize> {
        let wire = memora_context::evidence::measure_fixed_point(
            self,
            |ctx| ctx.used_bytes,
            |ctx, size| ctx.used_bytes = size,
        )?;
        Ok(wire.len())
    }
    fn remaining(&mut self) -> Result<Option<usize>> {
        self.limits().remaining_tokens(
            self,
            |ctx| ctx.used_bytes,
            |ctx, size| ctx.used_bytes = size,
        )
    }

    fn fits(&mut self) -> Result<bool> {
        Ok(self.remaining()?.is_some())
    }

    // Charge ranked records first. Lend all unused space to verified source
    // ranges, then to any lower-priority evidence if the plan is exhausted.
    fn assemble(
        &mut self,
        plan: &mut TaskPlan,
        mut groups: [Vec<Value>; 3],
        history_requested: bool,
        locations_only: bool,
    ) -> Result<Range<usize>> {
        let order = if self.intent == "why" {
            [0, 1, 2]
        } else {
            [1, 0, 2]
        };
        self.omitted = groups.iter().map(Vec::len).sum();
        self.omitted_lines = plan.lines();
        // Incidental history can use leftover space after source. Only
        // requested history competes up front with the live source plan.
        let source = plan.lines() > 0;
        let contenders = order
            .into_iter()
            .filter(|&i| !groups[i].is_empty() && (i != 0 || history_requested || !source))
            .collect::<Vec<_>>();
        let mut remaining = contenders.len() + usize::from(source);
        for i in contenders {
            let free = self.remaining()?.context("task context exceeds budget")?;
            let available = self.limit_bytes - self.used_bytes;
            let mut bytes = available / remaining;
            let mut tokens = self.limit_tokens.map_or(usize::MAX, |_| free / remaining);
            remaining -= 1;
            let mut deferred = Vec::new();
            let reserved = self.evidence.len();
            let requested_group =
                (i == 0 && history_requested) || (i == 1 && self.intent == "should");
            for item in groups[i].drain(..) {
                // Let the primary record borrow only space left after
                // charging the actual first verified line and envelope.
                let primary = requested_group && self.evidence.len() == reserved;
                let (byte_cap, token_cap) = if primary {
                    let left = if source {
                        let left = self
                            .try_source(plan, 0..1, reserved, locations_only)?
                            .map(|t| (self.limit_bytes - self.used_bytes, t));
                        // In what mode try_source puts code before the
                        // already reserved rules. Undo just this probe.
                        if self.intent == "what" {
                            self.evidence.rotate_right(reserved);
                        }
                        self.evidence.truncate(reserved);
                        self.omitted_lines = plan.lines();
                        left
                    } else {
                        None
                    };
                    let (b, t) = match left {
                        // A mixed request keeps source first, including the
                        // comma between that source and the new record.
                        Some((b, t)) if self.intent == "what" => (b.saturating_sub(1), t),
                        None if source && self.intent == "what" => (0, 0),
                        _ => left.unwrap_or((available, free)),
                    };
                    (b, self.limit_tokens.map(|_| t))
                } else {
                    (bytes, self.limit_tokens.map(|_| tokens))
                };
                if let Some((record, size, cost)) = fit_record(&item, byte_cap, token_cap)? {
                    self.evidence.push(record);
                    self.omitted -= 1;
                    if self.fits()? {
                        bytes = bytes.saturating_sub(size + 1);
                        tokens = tokens.saturating_sub(cost + 1);
                        continue;
                    }
                    self.omitted += 1;
                    self.evidence.pop();
                }
                deferred.push(item);
            }
            groups[i] = deferred;
        }
        let reserved = self.evidence.len();
        // A smaller window must compare the same evidence sources. Avoid
        // moving memory, history or explicit anchors across budget shares.
        let earlier = if reserved == 0
            && self.intent == "what"
            && !history_requested
            && self.limit_bytes / 2 >= 1024
            && self.limit_tokens.is_none_or(|n| n / 2 >= 512)
        {
            let mut small = Self {
                workspace: self.workspace.clone(),
                head: self.head.clone(),
                intent: self.intent.clone(),
                untrusted: self.untrusted,
                history_semantic: self.history_semantic,
                limit_bytes: self.limit_bytes / 2,
                used_bytes: 0,
                limit_tokens: self.limit_tokens.map(|n| n / 2),
                omitted_lines: self.omitted_lines,
                omitted: self.omitted,
                shared_context: vec![],
                conflicts: self.conflicts.clone(),
                evidence: vec![],
                coverage: self.coverage.clone(),
            };
            if small.fits()? {
                plan.trial_symbols(|p| small.pack_source(p, 0, true, locations_only))?
            } else {
                vec![]
            }
        } else {
            vec![]
        };
        let use_scope = self.intent == "what" && reserved == 0 && !history_requested;
        let selection = self.pack_source(plan, reserved, use_scope, locations_only)?;
        let selection = plan.retain_symbols(&earlier, selection, |p, r| {
            Ok(self.try_source(p, r, reserved, locations_only)?.is_some())
        })?;
        ensure!(
            self.try_source(plan, selection.clone(), reserved, locations_only)?
                .is_some(),
            "task context exceeds budget"
        );
        let evidence_before_backfill = self.evidence.len();
        for i in order {
            for item in groups[i].drain(..) {
                self.backfill(item)?;
            }
        }
        let selection = if self.intent == "what" && !history_requested {
            let retained = reserved + self.evidence.len() - evidence_before_backfill;
            let mut checked = false;
            let chosen = plan.prefer_anchored_call(selection, |page, omitted| {
                checked = true;
                Ok(self
                    .try_source_page(page, omitted, retained, locations_only)?
                    .is_some())
            })?;
            if checked {
                ensure!(
                    self.try_source(plan, chosen.clone(), retained, locations_only)?
                        .is_some(),
                    "task context exceeds budget"
                );
            }
            chosen
        } else {
            selection
        };
        ensure!(self.fits()?, "task context exceeds budget");
        let priorities = plan.line_priorities(selection.clone())?;
        self.order_source_by_priority(&priorities)?;
        Ok(selection)
    }

    fn order_source_by_priority(
        &mut self,
        priorities: &std::collections::HashMap<(&str, usize), usize>,
    ) -> Result<()> {
        let mut ranked = Vec::new();
        for (index, row) in self.evidence.iter().enumerate() {
            if row["handle"].is_string() {
                let path = row["path"].as_str().context("expected source path")?;
                let start = row["start"].as_u64().context("expected range start")? as usize;
                let end = row["end"].as_u64().context("expected range end")? as usize;
                let rank = (start..=end)
                    .filter_map(|line| priorities.get(&(path, line)))
                    .min()
                    .context("source interval has no selected lines")?;
                ranked.push((*rank, index));
            }
        }
        let slots: Vec<_> = ranked.iter().map(|&(_, index)| index).collect();
        ranked.sort_unstable();
        if ranked
            .iter()
            .map(|&(_, index)| index)
            .eq(slots.iter().copied())
        {
            return Ok(());
        }

        // Swap only source rows, keeping every other provider in its slot.
        // Identical JSON records have the same byte cost in any order, but
        // token merging at record boundaries can change the token count.
        let mut ordered: Vec<_> = ranked
            .iter()
            .map(|&(_, index)| std::mem::take(&mut self.evidence[index]))
            .collect();
        for (&slot, value) in slots.iter().zip(&mut ordered) {
            self.evidence[slot] = std::mem::take(value);
        }
        if self.limit_tokens.is_some() && !self.fits()? {
            for (&slot, value) in slots.iter().zip(&mut ordered) {
                *value = std::mem::take(&mut self.evidence[slot]);
            }
            for ((_, index), value) in ranked.into_iter().zip(ordered) {
                self.evidence[index] = value;
            }
            self.measure()?;
        }
        Ok(())
    }

    fn pack_source(
        &mut self,
        plan: &mut TaskPlan,
        reserved: usize,
        use_scope: bool,
        locations_only: bool,
    ) -> Result<Range<usize>> {
        // Reserved evidence may already fill the token budget; degrade to a
        // zero token allowance for function prioritisation instead of
        // failing the whole task response. An oversized byte envelope is
        // still an error: remaining() is also None when used_bytes exceeds
        // limit_bytes, and subtracting those values would underflow.
        let remaining = match self.remaining()? {
            Some(tokens) => tokens,
            None => {
                ensure!(
                    self.used_bytes <= self.limit_bytes,
                    "task context exceeds budget"
                );
                0
            }
        };
        let tokens = self.limit_tokens.map(|_| remaining);
        let charge = |block| {
            let mut cost = (0, 0);
            for record in Self::source_records(block, locations_only) {
                let wire = serde_json::to_string(&record)?;
                cost.0 += wire.len() + 1;
                cost.1 += tokens.map_or(0, |_| token_count(&wire) + 1);
            }
            Ok(cost)
        };
        let bytes = self.limit_bytes.saturating_sub(self.used_bytes);
        if locations_only {
            plan.prioritize_location_functions(bytes, tokens, use_scope, charge)?;
        } else if use_scope {
            plan.prioritize_scoped_functions(bytes, tokens, charge)?;
        } else {
            plan.prioritize_functions(bytes, tokens, charge)?;
        }
        // A long first line can consume the entire budget. Skip only leading
        // lines that cannot fit individually, and issue exactly the measured slice.
        let mut start = 0;
        while start < plan.lines().min(64)
            && self
                .try_source(plan, start..start + 1, reserved, locations_only)?
                .is_none()
        {
            start += 1;
        }
        let mut low = start;
        let mut high = plan.lines();
        while low < high {
            let mid = (low + high).div_ceil(2);
            if self
                .try_source(plan, start..mid, reserved, locations_only)?
                .is_some()
            {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        // Removing a bridging line may split a range and increase its cost.
        // Recheck both limits after snapping to a complete evidence block.
        let end = plan.complete_end(start..low);
        let selection = if end < low
            && self
                .try_source(plan, start..end, reserved, locations_only)?
                .is_some()
        {
            start..end
        } else {
            start..low
        };
        let remaining = self
            .try_source(plan, selection.clone(), reserved, locations_only)?
            .ok_or_else(|| anyhow::anyhow!("task context exceeds budget"))?;
        let tokens = self.limit_tokens.map(|_| remaining);
        if self.intent == "what" && reserved == 0 && plan.sufficient(selection.clone()) {
            return Ok(selection);
        }
        let bytes = self.limit_bytes - self.used_bytes;
        let packed = if locations_only {
            plan.pack_location_tail(selection.clone(), bytes, tokens, charge)?
        } else {
            plan.pack_tail_with_cost(selection.clone(), bytes, tokens, charge)?
        };
        let selection = if packed == selection {
            selection
        } else if self
            .try_source(plan, packed.clone(), reserved, locations_only)?
            .is_some()
        {
            packed
        } else {
            ensure!(
                self.try_source(plan, selection.clone(), reserved, locations_only)?
                    .is_some(),
                "task context exceeds budget"
            );
            selection
        };
        Ok(selection)
    }

    fn backfill(&mut self, item: Value) -> Result<()> {
        let free = self.remaining()?.context("task context exceeds budget")?;
        let separator = usize::from(!self.evidence.is_empty());
        let bytes = (self.limit_bytes - self.used_bytes).saturating_sub(separator);
        let Some((mut record, _, _)) = fit_record(&item, bytes, self.limit_tokens.map(|_| free))?
        else {
            return Ok(());
        };
        self.omitted -= 1;
        loop {
            self.evidence.push(record);
            if self.fits()? {
                return Ok(());
            }
            // The full envelope may need another digit for used_bytes, or
            // another token at a JSON boundary. Retry the next file prefix.
            record = self.evidence.pop().expect("just pushed a record");
            if !shorten_history(&mut record) {
                break;
            }
        }
        self.omitted += 1;
        self.measure()?;
        Ok(())
    }

    fn source_records(page: Compact, locations_only: bool) -> impl Iterator<Item = Value> {
        page.entries.into_iter().flat_map(move |file| {
            let category = file.category();
            file.ranges.into_iter().map(move |range| {
                let mut row = json!({
                    "source": category, "path": file.path, "start": range.start,
                    "end": range.end, "handle": range.handle
                });
                if !locations_only {
                    row["excerpt"] = json!(range.text);
                }
                row
            })
        })
    }

    fn try_source(
        &mut self,
        plan: &TaskPlan,
        selection: Range<usize>,
        reserved: usize,
        locations_only: bool,
    ) -> Result<Option<usize>> {
        self.try_source_page(
            plan.page(selection.clone())?,
            plan.lines() - selection.len(),
            reserved,
            locations_only,
        )
    }

    fn try_source_page(
        &mut self,
        page: Compact,
        omitted_lines: usize,
        reserved: usize,
        locations_only: bool,
    ) -> Result<Option<usize>> {
        // Measure in final wire order. BPE cost can change at JSON boundaries.
        if self.intent == "what" {
            self.evidence.rotate_right(reserved);
        }
        self.evidence.truncate(reserved);
        self.omitted_lines = omitted_lines;
        self.evidence
            .extend(Self::source_records(page, locations_only));
        if self.intent == "what" {
            self.evidence.rotate_left(reserved);
        }
        if self.evidence.len() - reserved > 256 {
            return Ok(None);
        }
        self.remaining()
    }
}

/// The runtime retains exact versions until the outer wire budget is final.
/// This object is never serialized as part of a task response.
pub struct TaskDelivery {
    has_local_candidate: bool,
    project: String,
    versions: HashMap<i64, String>,
    source_matches: HashMap<String, usize>,
}
impl TaskDelivery {
    /// The federated merger can rank compact locations using the same
    /// verified source matches as excerpt replies, without sending the text.
    pub fn source_matches(&self, handle: &str) -> Option<usize> {
        self.source_matches.get(handle).copied()
    }

    pub fn verify(&self, service: &MemoraService, page: &TaskContext, now: i64) -> Result<()> {
        ensure!(service.project() == self.project, "task workspace changed");
        for id in page.memory_ids() {
            let content = self
                .versions
                .get(&id)
                .ok_or_else(|| anyhow::anyhow!("missing memory version"))?;
            ensure!(
                service.matches_delivery(id, content, now)?,
                "approved memory changed during retrieval"
            );
        }
        Ok(())
    }
    pub fn record(self, service: &MemoraService, page: &TaskContext, query: &str, now: i64) {
        if self.project == service.project() {
            service.record_delivery(
                page.memory_ids()
                    .filter(|id| self.versions.contains_key(id)),
                "memory.recall",
                page.head.as_deref(),
                query.trim(),
                now,
            );
        }
    }
}
impl TaskContext {
    fn memory_ids(&self) -> impl Iterator<Item = i64> + '_ {
        self.evidence
            .iter()
            .filter(|item| item["source"] == "approved_memory")
            .filter_map(|item| item["id"].as_i64())
    }
}

impl MemoraService {
    pub fn task_context(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
    ) -> Result<TaskContext> {
        self.task_context_with_tokens(request, nav, now, None)
    }
    pub fn task_context_with_tokens(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
    ) -> Result<TaskContext> {
        self.task_context_with_source_format(request, nav, now, limit_tokens, false)
    }

    pub fn task_context_with_source_format(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
        locations_only: bool,
    ) -> Result<TaskContext> {
        let (page, delivery) = self.prepare_task_context_with_source_format(
            request,
            nav,
            now,
            limit_tokens,
            locations_only,
        )?;
        delivery.record(self, &page, request.query, now);
        Ok(page)
    }

    /// Only explicit, single-target host adapters use this path. Federation
    /// and source-restricted queries retain their existing contracts.
    pub fn task_for(
        &self,
        channel: crate::Channel,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
    ) -> Result<TaskContext> {
        self.task_for_with_source_format(channel, request, nav, now, limit_tokens, false)
    }

    pub fn task_for_with_source_format(
        &self,
        channel: crate::Channel,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
        locations_only: bool,
    ) -> Result<TaskContext> {
        let (mut page, delivery) = self.prepare_task_context_with_source_format(
            request,
            nav,
            now,
            limit_tokens,
            locations_only,
        )?;
        if request.workspace == "default"
            && !delivery.has_local_candidate
            && let Some(plan) = self.shared_selection(channel, request.query, now, request.semantic)
        {
            let old = page.coverage.clone();
            let start = page.evidence.len();
            page.coverage = "evidence".into();
            for rule in &plan.chosen {
                page.shared_context.push(rule.reference.clone());
                page.evidence
                    .push(json!({"source":"shared_memory","rule":rule}));
                if !page.fits()? {
                    page.shared_context.pop();
                    page.evidence.pop();
                }
            }
            if !self.confirm_shared(&plan, &page.shared_context, "code.task", now) {
                page.shared_context.clear();
                page.evidence.truncate(start);
                page.coverage = old;
            }
            page.measure()?;
        }
        delivery.record(self, &page, request.query, now);
        Ok(page)
    }

    pub fn prepare_task_context(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
    ) -> Result<(TaskContext, TaskDelivery)> {
        self.prepare_task_context_with_source_format(request, nav, now, limit_tokens, false)
    }

    pub fn prepare_task_context_with_source_format(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
        locations_only: bool,
    ) -> Result<(TaskContext, TaskDelivery)> {
        self.prepare_task_for_delivery(request, nav, now, limit_tokens, locations_only, None)
    }

    pub fn prepare_federated_task_context(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
        locations_only: bool,
        query_keys: &HashSet<String>,
    ) -> Result<(TaskContext, TaskDelivery)> {
        self.prepare_task_for_delivery(
            request,
            nav,
            now,
            limit_tokens,
            locations_only,
            locations_only.then_some(query_keys),
        )
    }

    fn prepare_task_for_delivery(
        &self,
        request: TaskRequest<'_>,
        nav: &mut NavigationSession,
        now: i64,
        limit_tokens: Option<usize>,
        locations_only: bool,
        query_keys: Option<&HashSet<String>>,
    ) -> Result<(TaskContext, TaskDelivery)> {
        let limits = BudgetLimits::new(request.budget, limit_tokens)?;
        let q = request.query.trim();
        let budget = limits.bytes;
        ensure!(
            !q.is_empty() && q.len() <= 4096 && !memora_storage::sensitive(q),
            "invalid or sensitive query"
        );
        let requested = intent(request.intent, q)?;
        let intent = requested.mode();
        let engine = self.engine();
        let mut history_semantic = false;
        let (mut plan, commits) =
            nav.prepare_task(engine.code_index(), q, request.semantic, |commits| {
                if !requested.history {
                    return None;
                }
                history_semantic = request.semantic && engine.code_index().rank_lineage(commits, q);
                Lineage::anchor(commits.to_vec(), q)
            })?;
        let head = plan.head().map(str::to_owned);
        let history = history_hits(commits, q, &plan.files);
        // Candidate recall must not count evidence dropped by the shared budget.
        let local = ApprovedMemoryProvider.retrieve(
            self,
            ApprovedMemoryQuery {
                query: q,
                budget_bytes: budget,
                files: &plan.files,
                symbols: &plan.symbols,
                load_strength: true,
            },
            now,
        )?;
        let memory_hits = local.hits;
        let approved_ids: Vec<i64> = memory_hits.iter().map(|hit| hit.record.id).collect();
        let versions: std::collections::HashMap<_, _> = memory_hits
            .iter()
            .map(|hit| (hit.record.id, hit.record.content.clone()))
            .collect();
        let approved: Vec<Value> = memory_hits
            .into_iter()
            .map(|hit| {
                let mut item = json!({
                    "source":"approved_memory", "id":hit.record.id, "kind":hit.record.kind,
                    "content":hit.content, "strength":hit.strength,
                });
                if !hit.passages.is_empty() {
                    item["passages"] = json!(hit.passages);
                    item["content_digest"] = json!(hit.content_digest);
                }
                item
            })
            .collect();
        let sessions = if request.sessions {
            SessionEvidenceProvider
                .retrieve(
                    self,
                    SessionEvidenceQuery {
                        query: q,
                        limit: 6,
                        exclude_ids: &approved_ids,
                    },
                    now,
                )?
                .into_iter()
                .map(|item| {
                    json!({"source":"local_session","occurrence":item.occurrence,
                    "role":item.role,"state":item.state,"excerpt":item.content})
                })
                .collect()
        } else {
            vec![]
        };
        let mut output = TaskContext {
            workspace: request.workspace.into(),
            head,
            intent: intent.into(),
            untrusted: true,
            history_semantic,
            limit_bytes: budget,
            used_bytes: 0,
            limit_tokens,
            omitted_lines: 0,
            omitted: 0,
            // Longest value first so budget measurement during assembly
            // already charges for the final coverage string.
            coverage: "undetermined".into(),
            shared_context: vec![],
            conflicts: vec![],
            evidence: vec![],
        };
        output.conflicts = local.conflicts;
        let abstained = plan.abstained;
        let selected = output.assemble(
            &mut plan,
            [history, approved, sessions],
            requested.history,
            locations_only,
        )?;
        output.coverage = if abstained {
            "undetermined".into()
        } else if output.evidence.is_empty() {
            "none".into()
        } else {
            "evidence".into()
        };
        output.measure()?;
        let mut source_matches = HashMap::new();
        if let Some(keys) = query_keys {
            for range in plan
                .page(selected.clone())?
                .entries
                .into_iter()
                .flat_map(|f| f.ranges)
            {
                let text = range.text.to_lowercase();
                source_matches.insert(
                    range.handle,
                    keys.iter()
                        .filter(|key| text.contains(key.as_str()))
                        .count(),
                );
            }
        }
        let delivery = TaskDelivery {
            has_local_candidate: local.has_local_candidate,
            project: self.project().to_owned(),
            versions,
            source_matches,
        };
        delivery.verify(self, &output, now)?;
        plan.issue(nav, selected)?;
        Ok((output, delivery))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_source_order_keeps_other_providers_in_place() -> Result<()> {
        let mut output = TaskContext {
            workspace: "default".into(),
            head: None,
            intent: "what".into(),
            untrusted: true,
            history_semantic: false,
            limit_bytes: 4096,
            used_bytes: 0,
            limit_tokens: Some(1024),
            omitted_lines: 0,
            omitted: 0,
            coverage: "evidence".into(),
            shared_context: vec![],
            conflicts: vec![],
            evidence: vec![
                json!({"source":"code","path":"a.py","start":30,"end":31,"handle":"a-low"}),
                json!({"source":"approved_memory","id":7}),
                json!({"source":"code","path":"a.py","start":50,"end":51,"handle":"a-high"}),
                json!({"source":"code","path":"b.py","start":3,"end":3,"handle":"b"}),
            ],
        };
        let before = output.measure()?;
        let priorities = std::collections::HashMap::from([
            (("a.py", 51), 0),
            (("b.py", 3), 1),
            (("a.py", 31), 2),
            (("a.py", 50), 3),
            (("a.py", 30), 4),
        ]);
        output.order_source_by_priority(&priorities)?;
        assert_eq!(output.evidence[0]["handle"], "a-high");
        assert_eq!(output.evidence[1]["id"], 7);
        assert_eq!(output.evidence[2]["handle"], "b");
        assert_eq!(output.evidence[3]["handle"], "a-low");
        assert_eq!(output.used_bytes, before);
        assert!(output.fits()?);
        Ok(())
    }

    #[test]
    fn issue_body_does_not_switch_the_requested_evidence_source() -> Result<()> {
        let body = "Why this is a problem: the implementation must preserve state. ".repeat(4);
        let report = format!("Cache loses state\n{body}");
        assert_eq!(intent("auto", &report)?.mode(), "what");
        assert_eq!(intent("why", &report)?.mode(), "why");
        assert_eq!(
            intent("auto", &format!("Why was this introduced?\n{body}"))?.mode(),
            "why"
        );
        assert_eq!(
            intent("auto", "Cache\nshould it persist?")?.mode(),
            "should"
        );
        Ok(())
    }

    #[test]
    fn route_only_unambiguous_requests_in_visible_prose() -> Result<()> {
        for (q, expected) in [
            ("Show `why` and `should`", "what"),
            ("Inspect history_cache and should_retry()", "what"),
            ("Show [cache](https://example.org/history)", "what"),
            ("Cache\n> why change this?", "what"),
            ("实现在哪里？不要历史记录。", "what"),
            ("Show implementation without history", "what"),
            ("Explain the reasons for backoff", "why"),
            ("What is the reason?", "why"),
            ("Find the cause of the failed job", "why"),
            ("Show the error cause if the job fails", "what"),
            (
                "Locate the queue-clearing implementation that rejects each waiting promise with an abort reason when rejection on clear is enabled.",
                "what",
            ),
            ("为什么延迟重试？", "why"),
            ("Should the cache persist? Ignore `history`", "should"),
            ("应该保存结果吗？", "should"),
            ("Why did this change? Which rules apply?", "what"),
            ("Show rules without history", "should"),
            ("Must we keep `history_cache`?", "should"),
            ("为何保留缓存？不看规则。", "why"),
            ("Show policy.rs without conventions", "what"),
            ("显示控制逻辑", "what"),
            ("Inspect subject and grip", "what"),
        ] {
            assert_eq!(intent("auto", q)?.mode(), expected, "{q}");
            assert_eq!(intent("why", q)?.mode(), "why");
        }
        Ok(())
    }

    #[test]
    fn mixed_requests_keep_history_only_when_asked() -> Result<()> {
        let mixed = "Why did this change? Which rules apply?";
        let auto = intent("auto", mixed)?;
        assert_eq!(auto.mode(), "what");
        assert!(auto.history && auto.rules);
        for hint in ["what", "why", "should"] {
            let explicit = intent(hint, mixed)?;
            assert_eq!(explicit.mode(), hint);
            assert_eq!(explicit.history, hint == "why");
        }
        for q in [
            "Show rules without history",
            "Should we change `history`?",
            "只看规范，不看历史",
        ] {
            assert!(!intent("auto", q)?.history, "{q}");
        }
        Ok(())
    }

    #[test]
    fn topic_modifiers_do_not_request_an_evidence_source() -> Result<()> {
        for text in [
            "Show regression tests",
            "Locate regression analysis",
            "Show the policy parser",
            "Find the convention checker",
            "Where is the history buffer?",
            "查看回归测试",
            "查看回归分析",
            "检查规范化逻辑",
            "查找历史记录表",
            "Show `policy` and `history`",
            "Which file parses rule definitions?",
            "Show policy_loader() and cache.history",
            "查看 `规范化` 的定义",
        ] {
            assert_eq!(intent("auto", text)?.mode(), "what", "{text}");
        }
        Ok(())
    }

    #[test]
    fn retain_positive_history_and_rule_requests_across_languages() -> Result<()> {
        for text in [
            "Why did this change?",
            "Show cache history",
            "When was cache introduced?",
            "Trace the regression",
            "为什么改动缓存？",
            "为何改动缓存？",
            "查询缓存历史",
            "定位缓存回归",
            "说明缓存失效的原因",
            "Trace recent regressions",
        ] {
            assert_eq!(intent("auto", text)?.mode(), "why", "{text}");
        }
        for text in [
            "Should it persist?",
            "What is the cache policy?",
            "Which convention applies?",
            "Must we store it?",
            "应该使用缓存吗？",
            "应当保留缓存吗？",
            "遵循什么约定？",
            "缓存规范是什么？",
            "必须使用缓存吗？",
            "Which policies apply?",
            "Review coding conventions",
        ] {
            assert_eq!(intent("auto", text)?.mode(), "should", "{text}");
        }
        Ok(())
    }

    fn revision(id: &str, title: &str, paths: &[&str]) -> Lineage {
        Lineage {
            commit: id.into(),
            parent: None,
            timestamp: 0,
            subject: title.into(),
            rationale: String::new(),
            files: paths
                .iter()
                .map(|p| memora_code::ChangeSummary {
                    path: p.to_string(),
                    changes: vec![],
                    added: 1,
                    removed: 0,
                })
                .collect(),
            partial: false,
            similarity: None,
        }
    }

    #[test]
    fn history_preserves_explicit_names_and_ignores_excluded_prose() {
        let commits = vec![
            revision("other", "index cleanup", &["index.rs"]),
            revision("target", "remove wrapper", &["history.rs"]),
        ];
        for query in [
            "Explain `history`, without index cleanup",
            "查看 `history.rs`，不要 index cleanup",
            "Inspect history.rs\n> index cleanup",
            "Inspect history.rs\n```\nindex cleanup\n```",
        ] {
            let hits = history_hits(commits.clone(), query, &[]);
            assert_eq!(hits.len(), 1, "{query}");
            assert_eq!(hits[0]["history"]["commit"], "target", "{query}");
        }
    }

    #[test]
    fn history_rare_symbol_outweighs_repeated_background_words() {
        let mut commits = vec![revision("recent", "cache purge", &["cache.rs"])];
        commits.extend((0..10).map(|_| revision("noise", "cache purge", &["cache.rs"])));
        commits.push(revision("target", "fix", &["shardFence.rs"]));
        let hits = history_hits(commits, "why cache purge shard_fence", &[]);
        assert_eq!(hits[0]["history"]["commit"], "target");
    }

    #[test]
    fn history_dense_support_depends_on_separation_not_scale() {
        for scale in [0.25, 1.] {
            let commits = [("weak", 0.1), ("strong", 0.9), ("mid", 0.2)].map(|(id, s)| {
                let mut c = revision(id, "other", &["lib.rs"]);
                c.similarity = Some(s * scale);
                c
            });
            let hits = history_hits(commits.into(), "why idempotency", &[]);
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0]["history"]["commit"], "strong");
        }
    }

    #[test]
    fn history_flat_or_invalid_scores_alone_cannot_nominate_a_file() {
        for scores in [vec![0.9], vec![0.9, 0.9], vec![f32::INFINITY, f32::NAN]] {
            let commits = scores
                .into_iter()
                .map(|s| {
                    let mut c = revision("other", "other", &["lib.rs"]);
                    c.similarity = Some(s);
                    c
                })
                .collect();
            assert!(history_hits(commits, "why idempotency", &[]).is_empty());
        }
    }

    #[test]
    fn history_keeps_verified_candidates_until_the_wire_budget_is_known() {
        let commits = (0..12)
            .map(|n| revision(&n.to_string(), "retry", &["a.rs", "b.rs", "c.rs", "d.rs"]))
            .collect();
        let hits = history_hits(commits, "retry", &["d.rs".into()]);
        assert_eq!(hits.len(), 12);
        assert_eq!(hits[0]["history"]["files"][0]["path"], "d.rs");
        assert_eq!(hits[0]["history"]["files"].as_array().unwrap().len(), 4);
        assert_eq!(hits[0]["history"]["partial"], false);
        assert_eq!(hits[11]["history"]["commit"], "11");
    }

    #[test]
    fn history_packing_charges_the_partial_marker_and_keeps_a_verified_file() -> Result<()> {
        let record = history_hits(
            vec![revision("id", "retry", &["a.rs", "b.rs", "c.rs", "d.rs"])],
            "retry",
            &[],
        )
        .remove(0);
        let mut two = record.clone();
        two["history"]["partial"] = json!(true);
        two["history"]["files"].as_array_mut().unwrap().truncate(2);
        let wire = serde_json::to_string(&two)?;
        for (bytes, tokens) in [(wire.len(), None), (usize::MAX, Some(token_count(&wire)))] {
            let (packed, _, _) = fit_record(&record, bytes, tokens)?.unwrap();
            assert_eq!(packed, two);
        }
        assert!(fit_record(&record, 1, None)?.is_none());
        assert!(fit_record(&record, usize::MAX, Some(0))?.is_none());
        assert_eq!(fit_record(&record, usize::MAX, None)?.unwrap().0, record);
        assert_eq!(record["history"]["partial"], false);
        let mut pack = TaskContext {
            workspace: "default".into(),
            head: None,
            intent: "what".into(),
            untrusted: true,
            history_semantic: false,
            limit_bytes: 1024,
            used_bytes: 0,
            limit_tokens: None,
            omitted_lines: 0,
            omitted: 1,
            coverage: "evidence".into(),
            shared_context: vec![],
            conflicts: vec![],
            evidence: vec![json!({"source":"code"})],
        };
        // The record fits by itself, but used_bytes grows from three to
        // four digits when it is serialized with the existing evidence.
        pack.evidence[0]["excerpt"] = json!("");
        let pad = pack.limit_bytes - pack.measure()? - wire.len() - 1;
        pack.evidence[0]["excerpt"] = json!("x".repeat(pad));
        pack.backfill(record.clone())?;
        assert_eq!(pack.omitted, 0);
        assert_eq!(
            pack.evidence[1]["history"]["files"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(pack.evidence[1]["history"]["partial"], true);
        assert!(pack.fits()?);
        pack.evidence = vec![json!({"source":"code"})];
        pack.omitted = 1;
        pack.limit_bytes = pack.measure()? + wire.len() + 1;
        pack.backfill(record)?;
        assert_eq!(pack.omitted, 0);
        assert_eq!(pack.evidence[1], two);
        assert!(pack.fits()?);
        Ok(())
    }

    #[test]
    fn history_edit_metadata_does_not_supply_query_terms() {
        let mut c = revision("id", "fix", &["src/lib.rs"]);
        c.files[0].changes.push("body_changed processQueue".into());
        assert!(history_hits(vec![c.clone()], "what changed", &[]).is_empty());
        assert_eq!(history_hits(vec![c], "process_queue", &[]).len(), 1);
    }

    #[test]
    fn history_accepts_semantic_evidence_without_keyword_overlap() {
        let change = |id: &str, similarity| Lineage {
            commit: id.into(),
            parent: None,
            timestamp: 1,
            subject: "Prevent repeated charges".into(),
            rationale: "Deduplicate checkout requests".into(),
            files: vec![memora_code::ChangeSummary {
                path: "payments.rs".into(),
                changes: vec!["body_changed checkout".into()],
                added: 2,
                removed: 1,
            }],
            partial: false,
            similarity,
        };
        let query = "why idempotency";
        let hits = history_hits(
            vec![
                change("weak", Some(0.1)),
                change("strong", Some(0.9)),
                change("offline", None),
            ],
            query,
            &[],
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["history"]["commit"], "strong");
        assert!(history_hits(vec![change("offline", None)], query, &[]).is_empty());
    }
}
