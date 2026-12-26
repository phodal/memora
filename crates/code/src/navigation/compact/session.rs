use super::*;

// No source text, prompts or snippets survive an MCP call. Bind the entire
// selectable plan to the original visible files, including unseen ranges.
pub(in crate::navigation) struct Cursor {
    head: Option<String>,
    id: String,
    project: String,
    files: Vec<(usize, String, String)>,
    order: Vec<(usize, usize)>,
    shown: HashSet<blake3::Hash>,
    semantic: bool,
    offline: bool,
}

impl NavigationSession {
    /// Unlike federation, the SDK submits only handles from this repository.
    pub fn verify_selected(&self, project: &str, handles: &HashSet<String>) -> Result<()> {
        if handles.is_empty() {
            return Ok(());
        }
        ensure!(
            handles
                .iter()
                .all(|h| self.issued.iter().any(|loc| &loc.handle == h)),
            "unknown selected handle"
        );
        self.verify_task_files(project, handles)
    }

    /// Recheck selected files after the other repositories have finished.
    pub fn verify_task_files(&self, project: &str, handles: &HashSet<String>) -> Result<()> {
        let allowed = visible(project)?;
        let mut checked = HashSet::new();
        for loc in self.issued.iter().filter(|l| handles.contains(&l.handle)) {
            ensure!(
                loc.project == project && allowed.contains(&loc.path),
                "workspace visibility changed"
            );
            if checked.insert(&loc.path) {
                let src = read(Path::new(project), &loc.path)?.context("source unavailable")?;
                ensure!(
                    digest(&src) == loc.hash && admissible(&loc.path, &src),
                    "source changed during retrieval"
                );
            }
        }
        Ok(())
    }

    /// Transfer only the handles returned by a shared multi-root budget.
    pub fn adopt_task(&mut self, other: Self, handles: &HashSet<String>) {
        self.issued.extend(
            other
                .issued
                .into_iter()
                .filter(|l| handles.contains(&l.handle)),
        );
        while self.issued.len() > 256 {
            self.issued.pop_front();
        }
    }

    pub(super) fn start(
        &mut self,
        plan: Plan,
        budget: Budget,
        mut order: Vec<(usize, usize)>,
        pair: &[(usize, usize)],
    ) -> Result<Compact> {
        order.truncate(4096);
        let mut cursor = Cursor {
            head: plan.head.clone(),
            id: plan.id.clone(),
            project: plan.project.clone(),
            files: plan
                .files
                .iter()
                .enumerate()
                .filter(|(i, _)| order.iter().any(|(j, _)| i == j))
                .map(|(i, f)| (i, f.path.clone(), f.hash.clone()))
                .collect(),
            order,
            shown: HashSet::new(),
            semantic: plan.semantic,
            offline: plan.offline,
        };
        verify_head(&plan.project, plan.head.as_deref())?;
        // A unique test/getter pair can stand alone. Keep every other
        // candidate available to additional_tokens on the same cursor.
        let page = if !pair.is_empty() && pair.iter().all(|p| cursor.order.contains(p)) {
            let focused = plan.render(pair)?;
            if budget.fits(&focused)? {
                focused
            } else {
                plan.page(budget, &cursor.order)?
            }
        } else {
            plan.page(budget, &cursor.order)?
        };
        self.issue(&plan, &page);
        cursor.record(&page);
        self.contexts.push_back(cursor);
        if self.contexts.len() > 16 {
            self.contexts.pop_front();
        }
        Ok(page)
    }

    pub fn additional(
        &mut self,
        index: &CodeIndex<'_>,
        id: &str,
        budget: Budget,
    ) -> Result<Compact> {
        let cursor = self
            .contexts
            .iter_mut()
            .find(|c| c.id == id && c.project == index.project)
            .context("unknown or expired context_id")?;
        let allowed = visible(index.project)?;
        let mut plan = Plan {
            head: cursor.head.clone(),
            id: id.into(),
            project: index.project.into(),
            files: vec![],
            items: vec![],
            trace_items: vec![],
            limit: cursor.files.len(),
            semantic: cursor.semantic,
            offline: cursor.offline,
        };
        let mut remap = HashMap::new();
        for (old, path, hash) in &cursor.files {
            let i = plan
                .file(&allowed, path, Some(hash))?
                .context("stale context: rerun code.context")?;
            remap.insert(*old, i);
        }
        let order = cursor
            .order
            .iter()
            .filter_map(|&(old, n)| {
                let i = remap[&old];
                let f = &plan.files[i];
                (!cursor
                    .shown
                    .contains(&fingerprint(&f.path, n, &f.lines[n - 1])))
                .then_some((i, n))
            })
            .collect::<Vec<_>>();
        verify_head(&plan.project, plan.head.as_deref())?;
        let page = plan.page(budget, &order)?;
        cursor.record(&page);
        self.issue(&plan, &page);
        Ok(page)
    }

    pub(super) fn issue(&mut self, plan: &Plan, page: &Compact) {
        for entry in &page.entries {
            let file = plan.files.iter().find(|f| f.path == entry.path).unwrap();
            for range in &entry.ranges {
                self.issued.push_back(Locator {
                    head: plan.head.clone(),
                    handle: range.handle.clone(),
                    project: plan.project.clone(),
                    path: entry.path.clone(),
                    hash: file.hash.clone(),
                    start: range.start,
                    end: range.end,
                });
            }
        }
        while self.issued.len() > 256 {
            self.issued.pop_front();
        }
    }
}
impl Cursor {
    fn record(&mut self, page: &Compact) {
        for entry in &page.entries {
            for range in &entry.ranges {
                for (i, line) in range.text.split('\n').enumerate() {
                    self.shown
                        .insert(fingerprint(&entry.path, range.start + i, line));
                }
            }
        }
    }
}
