//! Keep the verified plan only for the lifetime of a task request. The owner
//! measures the final response including other sources before issuing handles.
use super::*;
use std::ops::Range;

pub(super) fn trace_enabled() -> bool {
    std::env::var("MEMORA_TASK_TRACE").as_deref() == Ok("1")
}

struct Snapshot {
    tree: TrackedTree,
    allowed: HashSet<String>,
    checks: crate::FileChecks,
    report: crate::Report,
}

impl Snapshot {
    fn refresh(
        session: &mut NavigationSession,
        repo: &crate::GitRepo,
        index: &CodeIndex<'_>,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<(Self, Option<String>)> {
        let (tree, allowed) = TrackedTree::task_tree(index.project)?;
        let head = repo.head()?;
        let mut checks = std::mem::take(&mut session.task_checks);
        let report = index.refresh_inner(&tree, Some(&mut checks), progress, false, false)?;
        Ok((
            Self {
                tree,
                allowed,
                checks,
                report,
            },
            head,
        ))
    }

    fn verify(&self, root: &str, head: Option<&str>) -> Result<()> {
        let (tree, allowed) = TrackedTree::task_tree(root)?;
        ensure!(
            tree == self.tree && allowed == self.allowed,
            "workspace changed during retrieval, retry"
        );
        verify_head(root, head)
    }
}

pub struct TaskPlan {
    snapshot: Option<Snapshot>,
    plan: Plan,
    order: Vec<(usize, usize)>,
    boundaries: Vec<usize>,
    functions: Vec<definitions::Definition>,
    anchored_call: Option<callsite::AnchoredCall>,
    pub files: Vec<String>,
    pub source_first: bool,
    /// True when relevance abstention cleared the source hits: the host
    /// must be able to tell "undetermined" apart from weak evidence.
    pub abstained: bool,
    pub symbols: Vec<String>,
}

pub fn token_count(text: &str) -> usize {
    BPE.as_ref()
        .map_or(text.len(), |enc| enc.encode_ordinary(text).len())
}

mod callsite;
mod definitions;
mod links;
mod relevance;
mod test_passages;

pub(super) fn short_query_enabled() -> bool {
    links::enabled("MEMORA_TASK_LOCAL_FORMS")
}

impl Plan {
    fn trace_candidates(&self) -> impl Iterator<Item = &Evidence> {
        self.items.iter().chain(&self.trace_items)
    }
}

impl TaskPlan {
    /// Body text in a detailed issue may include unrelated history, quoted
    /// expectations or tracebacks. Infer the request from its heading.
    pub fn intent_text(query: &str) -> &str {
        if repair::report(query) {
            query.lines().next().unwrap_or(query)
        } else {
            query
        }
    }

    /// Visible, affirmative text for automatic evidence selection.
    pub fn intent_prose(query: &str) -> String {
        crate::search::affirmative_prose(Self::intent_text(query))
    }

    /// Check whether a task noun can stand as the head of its phrase.
    pub fn task_head(tail: &str) -> bool {
        crate::search::task_head(tail)
    }

    pub fn head(&self) -> Option<&str> {
        self.plan.head.as_deref()
    }

    pub fn lines(&self) -> usize {
        self.order.len()
    }

    /// Count-only diagnostics at the task planner boundary. Counts describe
    /// materialized source intervals, not the index's entire matching set.
    pub fn source_counts(&self) -> (usize, usize, usize, usize) {
        let candidate_files = self
            .plan
            .trace_candidates()
            .map(|e| e.file)
            .collect::<HashSet<_>>()
            .len();
        (
            candidate_files,
            self.plan.items.len() + self.plan.trace_items.len(),
            self.files.len(),
            self.order.len(),
        )
    }

    /// Prefer a complete final block. A single oversized block still admits
    /// a partial excerpt so a tight budget never discards all the evidence.
    pub fn complete_end(&self, selection: Range<usize>) -> usize {
        let end = self.boundaries.partition_point(|&n| n <= selection.end);
        self.boundaries[..end]
            .last()
            .copied()
            .filter(|&n| n > selection.start && selection.end - n <= 12)
            .unwrap_or(selection.end)
    }

    /// Keep the prefix intact and move selected later blocks immediately
    /// behind it. Shortening the returned range restores the original page.
    pub fn pack_tail(
        &mut self,
        kept: Range<usize>,
        bytes: usize,
        tokens: Option<usize>,
    ) -> Result<Range<usize>> {
        self.pack_tail_with_cost(kept, bytes, tokens, |page| {
            let wire = serde_json::to_string(&page.entries)?;
            Ok((wire.len(), tokens.map_or(0, |_| token_count(&wire))))
        })
    }

    /// Use the caller's source record format for marginal block costs.
    /// The caller must still check the assembled response against both limits.
    pub fn pack_tail_with_cost(
        &mut self,
        kept: Range<usize>,
        bytes: usize,
        tokens: Option<usize>,
        charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<Range<usize>> {
        self.pack_tail_for_format(kept, (bytes, tokens), true, charge)
    }

    pub fn pack_location_tail(
        &mut self,
        kept: Range<usize>,
        bytes: usize,
        tokens: Option<usize>,
        charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<Range<usize>> {
        self.pack_tail_for_format(kept, (bytes, tokens), false, charge)
    }

    fn pack_tail_for_format(
        &mut self,
        kept: Range<usize>,
        limits: (usize, Option<usize>),
        includes_source: bool,
        charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<Range<usize>> {
        ensure!(
            self.order.get(kept.clone()).is_some(),
            "invalid task selection"
        );
        let blocks = self.plan.additions(
            &self.order,
            &self.boundaries,
            kept.clone(),
            limits,
            includes_source,
            charge,
        )?;
        let mut end = kept.end;
        for block in blocks {
            // Later indexes are unchanged by rotations ending before them.
            self.order[end..block.end].rotate_right(block.len());
            self.boundaries.retain(|&n| n <= end || n > block.end);
            end += block.len();
            self.boundaries.push(end);
            self.boundaries.sort_unstable();
        }
        Ok(kept.start..end)
    }

    pub fn page(&self, selection: Range<usize>) -> Result<Compact> {
        self.plan.render(
            self.order
                .get(selection)
                .context("invalid task selection")?,
        )
    }

    /// Original priority of each selected line before rendering groups spans
    /// by file. A consumer with flat evidence can preserve that priority.
    pub fn line_priorities(
        &self,
        selection: Range<usize>,
    ) -> Result<HashMap<(&str, usize), usize>> {
        let order = self
            .order
            .get(selection)
            .context("invalid task selection")?;
        let mut priorities = HashMap::with_capacity(order.len());
        for (priority, &(file, line)) in order.iter().enumerate() {
            priorities
                .entry((self.plan.files[file].path.as_str(), line))
                .or_insert(priority);
        }
        Ok(priorities)
    }

    pub fn issue(self, session: &mut NavigationSession, selection: Range<usize>) -> Result<()> {
        self.issue_with_report(session, selection).map(|_| ())
    }

    /// Return refresh statistics only after source visibility and HEAD checks.
    pub fn issue_with_report(
        self,
        session: &mut NavigationSession,
        selection: Range<usize>,
    ) -> Result<Option<crate::Report>> {
        let page = self.page(selection.clone())?;
        ensure!(
            page.entries.iter().map(|f| f.ranges.len()).sum::<usize>() <= 256,
            "too many source intervals"
        );
        let report = if let Some(snapshot) = self.snapshot {
            snapshot.verify(&self.plan.project, self.plan.head.as_deref())?;
            session.task_checks = snapshot.checks;
            Some(snapshot.report)
        } else {
            verify_head(&self.plan.project, self.plan.head.as_deref())?;
            None
        };
        // Keep diagnostics out of the measured response and off MCP stdout.
        if trace_enabled() {
            let paths: Vec<_> = self.plan.files.iter().map(|f| &f.path).collect();
            let (candidates, origins): (Vec<_>, Vec<_>) = self
                .plan
                .trace_candidates()
                .map(|e| {
                    let origin = match e.origin {
                        Origin::Search => "search",
                        Origin::Companion => "companion",
                        Origin::Graph => "graph",
                        Origin::Explicit => "explicit",
                        Origin::Supplement => "supplement",
                    };
                    ((e.file, e.start, e.end), origin)
                })
                .unzip();
            let trace = serde_json::json!({
                "abstained":self.abstained,
                "origins":origins,
                "paths": paths, "candidates": candidates,
                "definitions": self.functions.iter().map(definitions::Definition::coordinates).collect::<Vec<_>>(),
                "packed": self.order, "selected": [selection.start,selection.end]
            });
            use std::io::Write;
            let _ = writeln!(std::io::stderr().lock(), "memora.task {trace}");
        }
        session.issue(&self.plan, &page);
        Ok(report)
    }
}

impl FileRanges {
    pub fn category(&self) -> &'static str {
        super::super::category(&self.path)
    }
}

impl NavigationSession {
    /// Warm the same verified index used by prepare_task, without issuing handles.
    pub fn prepare_index(
        &mut self,
        index: CodeIndex<'_>,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<(Option<String>, crate::Report)> {
        let repo = crate::GitRepo::open(index.project)?;
        let (snapshot, head) = Snapshot::refresh(self, &repo, &index, progress)?;
        snapshot.verify(index.project, head.as_deref())?;
        self.task_checks = snapshot.checks;
        Ok((head, snapshot.report))
    }

    /// The SDK only consumes working-tree spans. Avoid materializing unrelated
    /// commit summaries or storing Git history in its persistent cache.
    pub fn prepare_local_task(
        &mut self,
        index: CodeIndex<'_>,
        query: &str,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<TaskPlan> {
        self.prepare_source_task(index, query, false, progress)
    }

    /// Plan only selected working-tree source; callers explicitly request
    /// history from the separate lineage provider when they need it.
    pub fn prepare_source_task(
        &mut self,
        index: CodeIndex<'_>,
        query: &str,
        semantic: bool,
        progress: impl FnMut(usize, usize) -> Result<()>,
    ) -> Result<TaskPlan> {
        let repo = crate::GitRepo::open(index.project)?;
        let (snapshot, head) = Snapshot::refresh(self, &repo, &index, progress)?;
        let mut plan = self.plan_visible(index, query, semantic, None, head, &snapshot.allowed)?;
        plan.snapshot = Some(snapshot);
        Ok(plan)
    }

    /// Reuse index digests only inside this live session. Every task enumerates
    /// tracked and ignored paths again and re-reads all selected source bytes.
    /// A failed request drops its pending checks before returning.
    pub fn prepare_task(
        &mut self,
        index: CodeIndex<'_>,
        query: &str,
        semantic: bool,
        history_path: impl FnOnce(&mut [crate::Lineage]) -> Option<String>,
    ) -> Result<(TaskPlan, Vec<crate::Lineage>)> {
        let repo = crate::GitRepo::open(index.project)?;
        let (snapshot, head) = Snapshot::refresh(self, &repo, &index, |_, _| Ok(()))?;
        let allowed = &snapshot.allowed;
        let mut history = match &head {
            Some(id) => index.visible_lineage(&repo, id, allowed)?,
            None => Vec::new(),
        };
        let path = history_path(&mut history);
        let mut plan = self.plan_visible(index, query, semantic, path.as_deref(), head, allowed)?;
        plan.snapshot = Some(snapshot);
        Ok((plan, history))
    }

    pub fn task_plan(
        &self,
        index: CodeIndex<'_>,
        query: &str,
        semantic: bool,
        history_path: Option<&str>,
    ) -> Result<TaskPlan> {
        let head = crate::GitRepo::open(index.project)?.head()?;
        let allowed = visible(index.project)?;
        self.plan_visible(index, query, semantic, history_path, head, &allowed)
    }

    fn plan_visible(
        &self,
        index: CodeIndex<'_>,
        query: &str,
        semantic: bool,
        history_path: Option<&str>,
        head: Option<String>,
        allowed: &HashSet<String>,
    ) -> Result<TaskPlan> {
        #[cfg(feature = "local-model")]
        let index = match &self.cache {
            Some(cache) if index.cache.is_none() => index.with_cache(cache),
            _ => index,
        };
        let mut index = index;
        let q = query.trim();
        ensure!(
            !q.is_empty() && q.len() <= 4096 && !memora_storage::sensitive(q),
            "invalid or sensitive query"
        );
        index.evidence_pool = true;
        let structural = std::env::var("MEMORA_EVIDENCE_STRUCTURAL").as_deref() == Ok("1")
            && !repair::requested(q);
        let shared = repair::report(q)
            && history_path.is_none()
            && !q.chars().any(crate::search::han)
            && std::env::var("MEMORA_REPAIR_SLICES").as_deref() != Ok("0");
        let mut expanded = q.to_owned();
        let mut symbols = Vec::new();
        let mut abstained = false;
        let result = if allowed.iter().any(|p| TrackedTree::supports(Path::new(p))) {
            let mut result = index.search(q, 32, semantic, &[])?;
            if !structural && history_path.is_none() && relevance::abstain(q, &result, allowed) {
                result.hits.clear();
                abstained = true;
            } else {
                (result, expanded) =
                    index.expand_evidence(q, result, 32, semantic && !structural)?;
            }
            // The dictionary branch can supply the only supporting snippet for
            // a non-English request. Check it before abstaining.
            if !semantic
                && !structural
                && history_path.is_none()
                && links::enabled("MEMORA_TASK_ABSTAIN")
                && relevance::unsupported(q, &result, allowed)
            {
                result.hits.clear();
                abstained = true;
            }
            result.prefer_source(q);
            for hit in result.hits.iter().take(12) {
                if !symbols.contains(&hit.location.name) {
                    symbols.push(hit.location.name.clone());
                }
            }
            Some(result)
        } else {
            None
        };
        let source_first = shared
            && result
                .as_ref()
                .is_some_and(|r| !r.literal_only && !r.hits.is_empty());
        let mut plan = Plan {
            head,
            id: String::new(),
            project: index.project.into(),
            files: vec![],
            items: vec![],
            trace_items: vec![],
            limit: if source_first {
                NavigationOptions::default().limit
            } else {
                12
            },
            semantic: result.as_ref().is_some_and(|r| r.semantic),
            offline: result.as_ref().is_some_and(|r| r.offline),
        };
        let mut prompt = expanded.clone();
        if let Some(path) =
            history_path.filter(|p| allowed.contains(*p) && !memora_storage::sensitive(p))
        {
            prompt.push(' ');
            prompt.push_str(path);
        }
        let mut boundaries = vec![];
        let mut functions = Vec::new();
        let order = if abstained {
            Vec::new()
        } else if let Some(result) = result
            .as_ref()
            .filter(|r| structural && !source_first && !r.literal_only)
        {
            let seeds = plan.anchors(
                &index,
                allowed,
                &prompt,
                result,
                structural::enabled("GRAPH"),
            )?;
            plan.structural_order(
                &index,
                &self.layouts,
                &seeds,
                (q, &prompt),
                semantic,
                &mut boundaries,
            )
        } else {
            let seeds = plan.collect(
                &index,
                (&prompt, q),
                allowed,
                result.as_ref(),
                true,
                &self.layouts,
            )?;
            if !source_first {
                plan.focus(&prompt, &self.layouts);
                if result.as_ref().is_some_and(|r| !r.literal_only) {
                    plan.routes(&index, allowed, &seeds, &expanded)?;
                }
                if structural::enabled("SLICES") && result.as_ref().is_some_and(|r| !r.literal_only)
                {
                    plan.statements(&self.layouts, &prompt);
                }
                plan.blocks(&prompt, &self.layouts);
                if result.as_ref().is_some_and(|r| !r.literal_only) {
                    // Forwarding evidence is additive: a DB/schema error
                    // there must not fail the whole task plan.
                    let _ = plan.forwarding(&index, &seeds, q, &self.layouts);
                }
            }
            if let Some(r) = result.as_ref().filter(|r| !r.literal_only && !source_first) {
                if (links::enabled("MEMORA_TASK_LINKS") || links::enabled("MEMORA_TASK_COVERAGE"))
                    && history_path.is_none()
                    && !plan.items.iter().any(|e| e.origin == Origin::Explicit)
                    && !repair::requested(q)
                {
                    if links::enabled("MEMORA_TASK_LINKS") {
                        plan.named_sites(&index, q)?;
                        plan.property_links(&seeds, q);
                    }
                    if links::enabled("MEMORA_TASK_COVERAGE") {
                        plan.cover_roles();
                    }
                }
                functions = definitions::ranked(&mut plan, r, &self.layouts, &expanded);
            }
            let order = plan.order_blocks(&mut boundaries, functions.iter().map(|d| d.file));
            if !source_first
                && (result.as_ref().is_some_and(|r| !r.literal_only)
                    || crate::search::explicit_test_scope(q))
            {
                plan.prepend_test_passages(
                    &index,
                    allowed,
                    q,
                    order,
                    &mut boundaries,
                    &mut functions,
                )?
            } else {
                order
            }
        };
        let mut files = Vec::new();
        for &(i, _) in &order {
            let path = &plan.files[i].path;
            if !files.contains(path) {
                files.push(path.clone());
            }
        }
        // A verified inline location is an explicit request for this exact
        // call site. Keep the opt-out for controlled retrieval comparisons.
        let anchored_call = if std::env::var("MEMORA_CALLSITE_PAIRING").as_deref() != Ok("0") {
            match (crate::search::CallPosition::parse(q), result.as_ref()) {
                (Some(position), Some(result)) => {
                    callsite::AnchoredCall::find(&index, &mut plan, allowed, result, &position)?
                }
                _ => None,
            }
        } else {
            None
        };
        Ok(TaskPlan {
            anchored_call,
            functions,
            snapshot: None,
            source_first,
            abstained,
            plan,
            order,
            boundaries,
            files,
            symbols,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packing_skips_expensive_blocks_without_changing_the_kept_page() -> Result<()> {
        let file = File {
            path: "main.rs".into(),
            hash: "test".into(),
            lines: vec![
                "first".into(),
                "tiny".into(),
                "last".into(),
                "x".repeat(256),
            ],
        };
        let mut task = TaskPlan {
            source_first: false,
            abstained: false,
            snapshot: None,
            plan: Plan {
                head: None,
                id: String::new(),
                project: ".".into(),
                files: vec![file],
                items: vec![],
                trace_items: vec![],
                limit: 1,
                semantic: false,
                offline: false,
            },
            files: vec![],
            symbols: vec![],
            order: vec![(0, 1), (0, 4), (0, 2), (0, 3)],
            boundaries: vec![1, 2, 4],
            functions: vec![],
            anchored_call: None,
        };
        let counts = task.source_counts();
        assert_eq!(counts.1, 0);
        task.plan.trace_items.push(Evidence {
            file: 0,
            start: 1,
            end: 2,
            symbol: "trace".into(),
            role: Role::Read,
            origin: Origin::Supplement,
            confidence: 1.,
            score: 1.,
            cost: 1,
        });
        let traced = task.source_counts();
        assert!(
            task.plan
                .trace_candidates()
                .map(|e| e.origin)
                .eq([Origin::Supplement])
        );
        assert_eq!(traced.0, 1);
        assert_eq!(traced.1, 1);
        let handle = task.page(0..1)?.entries[0].ranges[0].handle.clone();
        assert_eq!(task.pack_tail(0..1, 8, None)?, 0..1);
        assert_eq!(task.pack_tail(0..1, 32, Some(1))?, 0..1);
        let kept = task.pack_tail(0..1, 32, Some(16))?;
        assert_eq!(kept, 0..3);
        assert_eq!(
            task.page(kept)?.entries[0].ranges[0].text,
            "first\ntiny\nlast"
        );
        assert_eq!(task.page(0..1)?.entries[0].ranges[0].handle, handle);
        assert_eq!(task.order[3], (0, 4));

        // Bridging two ranges removes a header, so even a saturated page
        // can afford this line. Never pull in the oversized fourth line.
        task.order = vec![(0, 1), (0, 3), (0, 4), (0, 2)];
        task.boundaries = vec![1, 2, 3, 4];
        let before = serde_json::to_string(&task.page(0..2)?)?;
        let kept = task.pack_tail(0..2, 0, Some(0))?;
        assert_eq!(kept, 0..3);
        let after = serde_json::to_string(&task.page(kept)?)?;
        assert!(after.len() < before.len() && token_count(&after) < token_count(&before));
        assert_eq!(task.order[3], (0, 4));
        Ok(())
    }

    #[test]
    fn detailed_repair_reuses_compact_source_order() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        std::fs::write(
            root.join("store.py"),
            "def refresh_cache(key):\n    return cache.pop(key)\n",
        )?;
        for args in [&["init", "-q"][..], &["add", "-f", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = || CodeIndex::new(&db, root.to_str().unwrap());
        index().refresh()?;
        let mut session = NavigationSession::default();
        let report = format!(
            "Cache refresh fails\n{}",
            "refresh_cache(key) fails on a missing key. ".repeat(5)
        );
        let plan = session.task_plan(index(), &report, false, None)?;
        assert!(plan.source_first && plan.lines() > 0);
        let page = session.compact(
            index(),
            &report,
            NavigationOptions {
                semantic: false,
                ..NavigationOptions::default()
            },
            Budget::new(Some(4096), None)?,
        )?;
        assert_eq!(
            serde_json::to_value(plan.page(0..plan.lines())?.entries)?,
            serde_json::to_value(page.entries)?
        );
        assert!(
            !session
                .task_plan(index(), "refresh_cache", false, None)?
                .source_first
        );
        assert!(
            !session
                .task_plan(index(), &report, false, Some("store.py"))?
                .source_first
        );
        Ok(())
    }

    #[test]
    fn history_path_does_not_name_a_repair_dependency() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let policy = format!(
            "class QuotaPolicy:\n    def authorize_charge(self, order):\n{}        return order.balance > 0\n",
            "        audit(order)\n".repeat(32)
        );
        for (path, text) in [
            (
                "app.py",
                "from policy import QuotaPolicy\n\ndef submit_payment(order):\n    return QuotaPolicy().authorize_charge(order)\n",
            ),
            ("QuotaPolicy.md", "notes\n"),
            ("policy.py", policy.as_str()),
        ] {
            std::fs::write(root.join(path), text)?;
        }
        for args in [&["init", "-q"][..], &["add", "-f", "."]] {
            assert!(
                std::process::Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = || CodeIndex::new(&db, root.to_str().unwrap());
        index().refresh()?;
        let session = NavigationSession::default();
        for (suffix, expected) in [("", false), (" in QuotaPolicy", true)] {
            let query = format!("Fix submit_payment(order) failure{suffix}");
            let task = session.task_plan(index(), &query, false, Some("QuotaPolicy.md"))?;
            // Ordinary search can still include the policy in either case.
            let named = task.plan.items.iter().any(|e| {
                e.origin == Origin::Graph
                    && e.role == Role::Definition
                    && e.symbol == "QuotaPolicy"
                    && e.end == policy.lines().count()
            });
            assert_eq!(named, expected, "{query}");
        }
        Ok(())
    }
}

#[test]
fn repeated_dead_assignments_do_not_expand_the_task_pool() -> Result<()> {
    let mut initial = HashMap::new();
    for count in [100, 900, 1800] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let mut src = String::from(
            "def calculate_cache_size(items):\n    return sum(map(len, items))\n\ndef unrelated():\n",
        );
        for i in 0..count {
            src.push_str(&format!("    cache = {i}\n"));
        }
        std::fs::write(root.join("store.py"), src)?;
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = || CodeIndex::new(&db, root.to_str().unwrap());
        index().refresh()?;
        let session = NavigationSession::default();
        for q in [
            "how does store calculate cache size",
            "store 如何计算 cache 大小",
        ] {
            let p = session.task_plan(index(), q, false, None)?;
            assert!(p.symbols.iter().any(|s| s == "calculate_cache_size"));
            let pool = p.plan.items.len();
            assert!(
                pool <= *initial.entry(q).or_insert(pool),
                "{q} {count} {pool}"
            );
            assert!(!p.plan.items.iter().any(|i| i.symbol == "cache"
                && i.role == Role::Write
                && i.start >= 5
                && i.score >= 100.));
        }
    }
    Ok(())
}
