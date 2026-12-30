//! Reconcile symbol ranking with the per-statement plan after history and
//! memory have taken their shares. The runtime owns the wire format and cost.
use super::*;

pub(super) struct Definition {
    pub(super) file: usize,
    // Call identity uses the full declaration even when the budget
    // selects just a requested branch within it.
    declaration: (usize, usize),
    consensus: bool,
    scoped: bool,
    test_passage: bool,
    lexical_rank: Option<usize>,
    owner_score: i32,
    start: usize,
    end: usize,
}

impl Definition {
    pub(super) fn coordinates(&self) -> (usize, usize, usize) {
        (self.file, self.declaration.0, self.declaration.1)
    }

    pub(super) fn test_passage(
        file: usize,
        declaration: (usize, usize),
        (start, end): (usize, usize),
    ) -> Self {
        Self {
            file,
            declaration,
            consensus: false,
            scoped: false,
            test_passage: true,
            lexical_rank: None,
            owner_score: 0,
            start,
            end,
        }
    }
}

fn owner_role_score(query: &str, name: &str) -> i32 {
    let Some((owner, _)) = name.rsplit_once("::") else {
        return 0;
    };
    let owner = owner
        .rsplit("::")
        .next()
        .unwrap_or(owner)
        .to_ascii_lowercase();
    if owner.is_empty() {
        return 0;
    }
    let query = query.to_ascii_lowercase();
    let mut score = 0;
    for (start, _) in query.match_indices(&owner) {
        let from = query[..start]
            .char_indices()
            .rev()
            .nth(31)
            .map_or(0, |(index, _)| index);
        let owner_end = start + owner.len();
        let to = query[owner_end..]
            .char_indices()
            .nth(32)
            .map_or(query.len(), |(index, _)| owner_end + index);
        let before = &query[from..start];
        let after = &query[owner_end..to];
        if before.contains("receiver") || after.contains("receiver") {
            score += 3;
        }
        if before.contains("wrapper") || after.contains("wrapper") {
            score -= 3;
        }
    }
    score
}

pub(super) fn ranked(
    plan: &mut Plan,
    result: &Results,
    layouts: &Layouts,
    q: &str,
) -> Vec<Definition> {
    // A path supplied by the caller already anchors the source order.
    if plan.items.iter().any(|e| e.origin == Origin::Explicit) {
        return vec![];
    }
    let requested = q
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| crate::search::compound_identifier(s))
        .collect::<HashSet<_>>();
    let consensus = result.leading_definition(q);
    let mut seen = HashSet::new();
    let mut ranked: Vec<_> = result
        .hits
        .iter()
        .enumerate()
        .filter_map(|(index, hit)| {
            let loc = &hit.location;
            if loc.kind != "function" {
                return None;
            }
            let hash = result.checked.get(&loc.path)?.as_ref()?;
            let file = plan
                .files
                .iter()
                .position(|f| f.path == loc.path && f.hash == *hash)?;
            if !requested.is_empty()
                && seen.insert((file, loc.start, loc.end))
                && loc.end.saturating_sub(loc.start) > 56
                && let Some((start, end)) =
                    structural::branch(layouts, &plan.files[file], loc.start, &requested)
                && end <= loc.end
                && let Some(anchor) = plan
                    .items
                    .iter()
                    .find(|e| e.file == file && e.origin == Origin::Search && e.start == loc.start)
            {
                let seed = candidates::Seed {
                    file,
                    start,
                    end,
                    symbol: anchor.symbol.clone(),
                    role: Role::Read,
                    score: anchor.score,
                    confidence: anchor.confidence,
                    origin: Origin::Search,
                };
                plan.offer(&seed, start, end, seed.score);
                return Some(Definition {
                    file,
                    declaration: (loc.start, loc.end),
                    consensus: false,
                    scoped: false,
                    test_passage: false,
                    lexical_rank: hit.lexical_rank,
                    owner_score: owner_role_score(q, &loc.name),
                    start,
                    end,
                });
            }
            Some(Definition {
                file,
                declaration: (loc.start, loc.end),
                consensus: index == 0 && consensus,
                scoped: false,
                test_passage: false,
                lexical_rank: hit.lexical_rank,
                owner_score: owner_role_score(q, &loc.name),
                start: loc.start,
                end: loc.end,
            })
        })
        .collect();
    if ranked.len() < 2 {
        return ranked;
    }
    // Promote a consumer or producer of the first result before computing
    // per-rank shares. An unrelated caller or a spelling match is insufficient.
    let mut peers = BTreeSet::new();
    for hit in &result.hits {
        let caller = &hit.location;
        if caller.kind != "function" || hit.callees.len() < 2 {
            continue;
        }
        let Some(file) = plan.files.iter().find(|f| {
            f.path == caller.path
                && result.checked.get(&f.path).and_then(Option::as_ref) == Some(&f.hash)
        }) else {
            continue;
        };
        let mut sites = HashMap::new();
        for callee in &hit.callees {
            let Some(line) = callee
                .call_line
                .filter(|n| (caller.start..=caller.end).contains(n))
            else {
                continue;
            };
            let target = ranked
                .iter()
                .position(|d| {
                    plan.files[d.file].path == callee.path
                        && d.declaration == (callee.start, callee.end)
                })
                .filter(|_| {
                    crate::relation_provenance(
                        callee.resolution.as_deref(),
                        callee.confidence.map(f64::from),
                    ) != crate::Provenance::Ambiguous
                });
            sites
                .entry(line)
                .and_modify(|v| *v = None)
                .or_insert(target);
        }
        let leading_caller = ranked.first().is_some_and(|d| {
            plan.files[d.file].path == caller.path && d.declaration == (caller.start, caller.end)
        });
        peers.extend(structural::coupled(layouts, file, &sites, leading_caller));
    }
    if !peers.is_empty() {
        for (next, i) in (1..).zip(peers.into_iter().filter(|&i| i != 0)) {
            ranked[next..=i].rotate_right(1);
        }
    }
    // Preserve a first-place lexical definition when graph expansion has
    // interleaved lower-confidence companions ahead of it. The lexical rank
    // is already computed from the verified current-source index, so this is
    // a general evidence tie-break rather than a repository-specific rule.
    if let Some(index) = ranked
        .iter()
        .position(|definition| definition.lexical_rank == Some(1))
        .filter(|index| *index > 0)
    {
        ranked[0..=index].rotate_right(1);
    }
    if let Some(index) = ranked
        .iter()
        .position(|definition| definition.owner_score > 0)
        .filter(|index| *index > 0)
    {
        ranked[0..=index].rotate_right(1);
    }
    // A type can win retrieval before any of its methods. Carry that
    // scope into source packing so sibling implementations from other
    // types do not claim all the definition slots first.
    if let Some(first) = scoped_definition(plan, result, &ranked) {
        ranked[first].scoped = true;
    }
    ranked
}

fn scoped_definition(plan: &Plan, result: &Results, ranked: &[Definition]) -> Option<usize> {
    let (head, rest) = result.hits.split_first()?;
    let parent = &head.location;
    if parent.kind != "type"
        || head.expanded_from.is_some()
        || (head.lexical_rank.is_none() && head.similarity.is_none())
    {
        return None;
    }
    let hash = result.checked.get(&parent.path)?.as_ref()?;
    let file = plan
        .files
        .iter()
        .position(|f| f.path == parent.path && f.hash == *hash)?;
    let child = rest.iter().find(|hit| {
        let loc = &hit.location;
        hit.expanded_from.is_none()
            && (hit.lexical_rank.is_some() || hit.similarity.is_some())
            && loc.kind == "function"
            && loc.path == parent.path
            && loc.start > parent.start
            && loc.end <= parent.end
            && loc
                .name
                .rsplit_once("::")
                .is_some_and(|(owner, _)| owner == parent.name)
    })?;
    ranked
        .iter()
        .position(|d| d.file == file && d.declaration == (child.location.start, child.location.end))
}

// Compare the largest fraction consumed of either resource, following
// Ghodsi et al. (NSDI 2011). Scale to a common denominator so comparisons
// are exact even for tight caps. Byte-only requests have one resource.
fn dominant(bytes: usize, tokens: Option<usize>, used: (usize, usize)) -> u128 {
    match tokens {
        Some(limit) => (used.0 as u128 * limit as u128).max(used.1 as u128 * bytes as u128),
        None => used.0 as u128,
    }
}

impl TaskPlan {
    /// Once all retrieved definitions and their supporting graph, test
    /// and explicit ranges are covered, further supplemental text cannot
    /// add another verified target. Never stop on a partial declaration.
    pub fn sufficient(&self, selection: Range<usize>) -> bool {
        if !self.functions.first().is_some_and(|d| d.consensus) {
            return false;
        }
        let Some(coords) = self.order.get(selection) else {
            return false;
        };
        let covered: HashSet<_> = coords.iter().copied().collect();
        let includes = |file, start, end| {
            end >= start
                && end - start < covered.len()
                && (start..=end).all(|n| covered.contains(&(file, n)))
        };
        self.functions
            .iter()
            .all(|d| includes(d.file, d.declaration.0, d.declaration.1))
            && self
                .plan
                .items
                .iter()
                .filter(|e| e.origin != Origin::Supplement)
                .all(|e| includes(e.file, e.start, e.end))
    }

    /// Run a smaller serialization trial on this verified snapshot. Retain
    /// only *complete* declarations, never arbitrary lines or partial arms.
    /// The trial may reorder coordinates but cannot issue handles.
    pub fn trial_symbols(
        &mut self,
        trial: impl FnOnce(&mut Self) -> Result<Range<usize>>,
    ) -> Result<Vec<usize>> {
        if self.functions.is_empty() {
            return Ok(vec![]);
        }
        let saved = (self.order.clone(), self.boundaries.clone());
        let result = trial(self).and_then(|range| self.complete_symbols(range));
        (self.order, self.boundaries) = saved;
        result
    }

    fn complete_symbols(&self, range: Range<usize>) -> Result<Vec<usize>> {
        let selected: HashSet<_> = self
            .order
            .get(range)
            .context("invalid task selection")?
            .iter()
            .copied()
            .collect();
        Ok(self
            .functions
            .iter()
            .enumerate()
            .filter_map(|(i, d)| {
                let (start, end) = d.declaration;
                (end >= start
                    && end - start < selected.len()
                    && (start..=end).all(|n| selected.contains(&(d.file, n))))
                .then_some(i)
            })
            .collect())
    }

    /// Preserve the union of complete symbols when feasible. Rank, ranges
    /// and handles come from this plan only. Roll back if the union costs
    /// more than the final limits or would displace another complete hit.
    pub fn retain_symbols(
        &mut self,
        earlier: &[usize],
        selected: Range<usize>,
        mut fits: impl FnMut(&Self, Range<usize>) -> Result<bool>,
    ) -> Result<Range<usize>> {
        if earlier.is_empty() {
            return Ok(selected);
        }
        let current = self.complete_symbols(selected.clone())?;
        if earlier.iter().all(|i| current.contains(i)) {
            return Ok(selected);
        }
        let mut required = HashSet::new();
        for &i in earlier.iter().chain(&current) {
            let def = self.functions.get(i).context("invalid symbol index")?;
            let (start, end) = def.declaration;
            ensure!(
                end.saturating_sub(start) < self.lines(),
                "invalid symbol range"
            );
            required.extend((start..=end).map(|n| (def.file, n)));
        }
        let mut order = Vec::with_capacity(self.lines());
        for &pos in &self.order {
            if required.contains(&pos) {
                order.push(pos);
            }
        }
        if order.len() != required.len() {
            return Ok(selected);
        }
        let mut end = order.len();
        let mut boundaries = vec![end];
        let mut from = 0;
        for &to in &self.boundaries {
            order.extend(
                self.order[from..to]
                    .iter()
                    .filter(|p| !required.contains(*p)),
            );
            if order.len() > *boundaries.last().unwrap() {
                boundaries.push(order.len());
            }
            from = to;
        }
        let original = std::mem::replace(&mut self.order, order);
        if !fits(self, 0..end)? {
            self.order = original;
            return Ok(selected);
        }
        // Fill by complete ranked blocks. Measure the actual merged ranges,
        // including metadata and tokenization, on every trial.
        let mut low = 0;
        let mut high = boundaries.len();
        while low + 1 < high {
            let mid = (low + high) / 2;
            if fits(self, 0..boundaries[mid])? {
                low = mid;
                end = boundaries[mid];
            } else {
                high = mid;
            }
        }
        self.boundaries = boundaries;
        Ok(0..end)
    }

    // Only charge surviving lines of a statement. Its remaining spans
    // may need separate headers after overlapping definitions are removed.
    fn competing_blocks<'a>(
        &'a self,
        available: &'a HashSet<(usize, usize)>,
        candidate: &'a Definition,
    ) -> impl Iterator<Item = Vec<(usize, usize)>> + 'a {
        let mut from = 0;
        self.boundaries.iter().filter_map(move |&to| {
            let coords = self.order[from..to]
                .iter()
                .copied()
                .filter(|&(f, n)| {
                    available.contains(&(f, n))
                        && !(f == candidate.file && (candidate.start..=candidate.end).contains(&n))
                })
                .collect::<Vec<_>>();
            from = to;
            (!coords.is_empty()).then_some(coords)
        })
    }

    /// Balance competing views by marginal cost. A leading statement block
    /// already included in a complete definition needs no second reservation.
    /// Promote only coordinates that survived verification and ranking.
    pub fn prioritize_functions(
        &mut self,
        bytes: usize,
        tokens: Option<usize>,
        charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<()> {
        self.prioritize_definitions(bytes, tokens, false, true, charge)
    }

    /// Carry the leading type's verified method into a source-only task.
    pub fn prioritize_scoped_functions(
        &mut self,
        bytes: usize,
        tokens: Option<usize>,
        charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<()> {
        self.prioritize_definitions(bytes, tokens, true, true, charge)
    }

    /// Match the rendered location cost. Source length is not a lower bound
    /// in this format and must not reject a verified definition.
    pub fn prioritize_location_functions(
        &mut self,
        bytes: usize,
        tokens: Option<usize>,
        use_scope: bool,
        charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<()> {
        self.prioritize_definitions(bytes, tokens, use_scope, false, charge)
    }

    fn prioritize_definitions(
        &mut self,
        bytes: usize,
        tokens: Option<usize>,
        use_scope: bool,
        includes_source: bool,
        mut charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<()> {
        if self.functions.is_empty() {
            return Ok(());
        }
        let mut remaining_bytes = bytes;
        let mut remaining_tokens = tokens;
        let mut available: HashSet<_> = self.order.iter().copied().collect();
        let mut order = Vec::with_capacity(self.lines());
        let mut boundaries = vec![];
        let mut exclusive = (0, 0);
        let mut costs = std::collections::HashMap::new();
        let scoped = if use_scope {
            self.functions
                .iter()
                .position(|d| d.scoped)
                .filter(|i| *i != 0)
        } else {
            None
        };
        let candidates = scoped
            .into_iter()
            .map(|i| (i, true))
            .chain((0..self.functions.len()).map(|i| (i, false)));
        let mut promoted = None;
        for (index, scope_attempt) in candidates {
            if promoted == Some(index) {
                continue;
            }
            let candidate = &self.functions[index];
            let Definition {
                file,
                start,
                end,
                test_passage,
                ..
            } = *candidate;
            if start >= end || !(start..=end).all(|n| available.contains(&(file, n))) {
                continue;
            }
            // A lower-ranked definition must also fit an equal share of
            // the source budget among all candidates through its rank.
            let rank = if scope_attempt {
                1
            } else {
                index + 1 + usize::from(promoted.is_some_and(|i| index < i))
            };
            // Test passages are an independent, query-specific evidence
            // source. Keep their share bounded without making a late
            // relevant passage pay an ever-smaller fraction of the budget.
            // The cap still prevents a long tail from taking the whole page.
            let share_rank = if test_passage { rank.min(4) } else { rank };
            let byte_cap = remaining_bytes.min(bytes / share_rank);
            let f = &self.plan.files[file];
            let lines = &f.lines[start - 1..end];
            if includes_source && lines.iter().map(String::len).sum::<usize>() > byte_cap {
                continue;
            }
            let block: Vec<_> = (start..=end).map(|n| (file, n)).collect();
            let (size, cost) = charge(self.plan.render(&block)?)?;
            if size > byte_cap || tokens.is_some_and(|n| cost > n / share_rank) {
                continue;
            }
            if remaining_tokens.is_some_and(|limit| cost > limit) {
                continue;
            }
            let after_bytes = remaining_bytes - size;
            let after_tokens = remaining_tokens.map(|limit| limit - cost);
            // A definition already leading the statement queue advances
            // both streams. Otherwise compare the cumulative cost of the
            // proposed promotion with the independent statement prefix.
            let shared = self
                .order
                .iter()
                .filter(|p| available.contains(*p))
                .take(block.len())
                .all(|&(f, n)| f == file && (start..=end).contains(&n));
            if !shared {
                let proposed = (exclusive.0 + size, tokens.map_or(0, |_| exclusive.1 + cost));
                let target = dominant(bytes, tokens, proposed);
                let mut reserved = (0usize, 0usize);
                for (i, coords) in self.competing_blocks(&available, candidate).enumerate() {
                    let mut next = reserved;
                    for span in coords.chunk_by(|&(f, i), &(g, j)| f == g && j == i + 1) {
                        let key = (span[0], span.len());
                        let (b, t) = if let Some(&cost) = costs.get(&key) {
                            cost
                        } else {
                            let cost = charge(self.plan.render(span)?)?;
                            costs.insert(key, cost);
                            cost
                        };
                        next.0 = next.0.saturating_add(b);
                        next.1 = next.1.saturating_add(t);
                    }
                    // Keep the first independent block. Stop at the complete
                    // prefix closest to the proposed dominant share.
                    let finish = dominant(bytes, tokens, next);
                    if i > 0
                        && finish > target
                        && finish - target > target - dominant(bytes, tokens, reserved)
                    {
                        break;
                    }
                    reserved = next;
                    // A unique winner in both channels competes with the
                    // first independent block. Keep that block intact even
                    // if a full definition would otherwise fit on its own.
                    if candidate.consensus
                        || finish >= target
                        || reserved.0 > after_bytes
                        || after_tokens.is_some_and(|t| reserved.1 > t)
                    {
                        break;
                    }
                }
                if reserved.0 > after_bytes || after_tokens.is_some_and(|t| reserved.1 > t) {
                    continue;
                }
                exclusive = proposed;
            }
            if scope_attempt {
                promoted = Some(index);
            }
            remaining_tokens = after_tokens;
            remaining_bytes = after_bytes;
            for coord in block {
                available.remove(&coord);
                order.push(coord);
            }
            boundaries.push(order.len());
        }
        if order.is_empty() {
            return Ok(());
        }
        let mut start = 0;
        for &end in &self.boundaries {
            let previous = order.len();
            order.extend(
                self.order[start..end]
                    .iter()
                    .filter(|p| available.contains(*p)),
            );
            if order.len() > previous {
                boundaries.push(order.len());
            }
            start = end;
        }
        debug_assert_eq!(order.len(), self.lines());
        self.order = order;
        self.boundaries = boundaries;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task() -> TaskPlan {
        let file = File {
            path: "src/名字.rs".into(),
            hash: "fixture".into(),
            lines: (1..=9).map(|n| format!("line {n}")).collect(),
        };
        TaskPlan {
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
            anchored_call: None,
            functions: [(4, 6), (1, 3), (2, 3), (7, 9)]
                .into_iter()
                .map(|(start, end)| Definition {
                    file: 0,
                    declaration: (start, end),
                    consensus: false,
                    scoped: false,
                    test_passage: false,
                    lexical_rank: None,
                    owner_score: 0,
                    start,
                    end,
                })
                .collect(),
            // The last function has a hole. Never fill it from the file.
            order: [1, 4, 7, 2, 3, 9, 5, 6].map(|n| (0, n)).to_vec(),
            boundaries: vec![1, 2, 3, 5, 6, 8],
            files: vec![],
            symbols: vec![],
            source_first: false,
        }
    }

    #[test]
    fn owner_role_score_handles_multibyte_query_context() {
        let query = format!(
            "{} receiver Cache::build {}",
            "请".repeat(40),
            "界".repeat(40)
        );
        assert_eq!(owner_role_score(&query, "Cache::build"), 3);
        assert!(owner_role_score(&"receiver Cache ".repeat(100), "Cache::build") > 0);
        assert_eq!(
            owner_role_score("请找到 receiver 的 Wrapper::build 调用", "Wrapper::build"),
            3
        );
        assert_eq!(
            owner_role_score("请找到 wrapper 的 Receiver::build 调用", "Receiver::build"),
            -3
        );
    }

    #[test]
    fn scoped_definition_competes_under_both_source_caps() -> Result<()> {
        for (bytes, tokens, use_scope, first) in [
            (210, 70, false, 4),
            (210, 70, true, 1),
            (209, 70, true, 4),
            (210, 69, true, 4),
            (100, 70, true, 4),
            (210, 30, true, 4),
        ] {
            let mut page = task();
            page.functions.truncate(2);
            page.functions[1].scoped = true;
            page.order = [4, 5, 6, 1, 2, 3].map(|n| (0, n)).to_vec();
            page.boundaries = vec![3, 6];
            page.prioritize_definitions(bytes, Some(tokens), use_scope, true, |block| {
                Ok(if block.entries[0].ranges[0].start == 1 {
                    (130, 45)
                } else {
                    (80, 25)
                })
            })?;
            assert_eq!(page.order[0], (0, first), "{bytes}/{tokens}/{use_scope}");
            assert_eq!(page.boundaries[0], 3);
        }
        Ok(())
    }

    #[test]
    fn stopping_requires_full_declarations_and_dependency_ranges() {
        let mut p = task();
        p.order.sort_unstable();
        p.functions.truncate(3);
        assert!(!p.sufficient(0..6));
        p.functions[0].consensus = true;
        assert!(!p.sufficient(0..5));
        assert!(p.sufficient(0..6));
        p.plan.items.push(Evidence {
            file: 0,
            start: 7,
            end: 7,
            symbol: "guard".into(),
            role: Role::Call,
            origin: Origin::Graph,
            confidence: 1.,
            score: 1.,
            cost: 0,
        });
        assert!(!p.sufficient(0..6));
        assert!(p.sufficient(0..7));
    }

    #[test]
    fn progressive_union_restores_trials_and_does_not_displace_complete_symbols() -> Result<()> {
        let mut page = task();
        let original = page.order.clone();
        let saved = page.trial_symbols(|p| {
            p.order.sort_unstable();
            Ok(0..3)
        })?;
        assert_eq!(saved, [1, 2]);
        assert_eq!(page.order, original);
        page.order.sort_unstable();
        page.order.rotate_left(3);
        let before = page.order.clone();
        let unchanged = page.retain_symbols(&saved, 0..3, |_, r| Ok(r.len() <= 5))?;
        assert_eq!(unchanged, 0..3);
        assert_eq!(page.order, before);
        let range = page.retain_symbols(&saved, 0..3, |_, r| Ok(r.len() <= 6))?;
        assert_eq!(page.complete_symbols(range)?, [0, 1, 2]);
        page.order.sort_unstable();
        let mut all = original;
        all.sort_unstable();
        assert_eq!(page.order, all);
        Ok(())
    }

    #[test]
    fn compare_the_actual_cost_of_the_competing_statement() -> Result<()> {
        for (statement_bytes, statement_tokens, accepted) in
            [(100, 30, true), (101, 30, false), (100, 31, false)]
        {
            let mut page = task();
            page.functions.truncate(1);
            // Exactly one competing statement, regardless of its price.
            page.order = [1, 4, 5, 6].map(|n| (0, n)).to_vec();
            page.boundaries = vec![1, 4];
            let original = page.order.clone();
            page.prioritize_functions(400, Some(120), |block| {
                let r = &block.entries[0].ranges[0];
                Ok(if r.start == 4 {
                    (300, 90)
                } else {
                    (statement_bytes, statement_tokens)
                })
            })?;
            if accepted {
                assert_eq!(&page.order[..4], &[(0, 4), (0, 5), (0, 6), (0, 1)]);
            } else {
                assert_eq!(page.order, original);
            }
        }
        Ok(())
    }

    #[test]
    fn consensus_keeps_a_complete_independent_block_under_both_caps() -> Result<()> {
        for (bytes, tokens, admit) in [(400, 120, true), (399, 120, false), (400, 119, false)] {
            let mut page = task();
            page.functions.truncate(1);
            page.functions[0].consensus = true;
            page.prioritize_functions(bytes, Some(tokens), |block| {
                Ok(if block.entries[0].ranges[0].start == 4 {
                    (300, 90)
                } else {
                    (100, 30)
                })
            })?;
            assert_eq!(page.order[0] == (0, 4), admit);
        }
        Ok(())
    }

    #[test]
    fn several_small_statements_can_outweigh_one_large_definition() -> Result<()> {
        let mut page = task();
        page.functions.truncate(1);
        let original = page.order.clone();
        page.prioritize_functions(400, Some(120), |block| {
            let r = &block.entries[0].ranges[0];
            Ok(if r.start == 4 { (300, 90) } else { (100, 30) })
        })?;
        assert_eq!(page.order, original);
        Ok(())
    }

    #[test]
    fn reserve_the_closest_complete_prefix_on_either_side_of_the_target() -> Result<()> {
        for (next, promote) in [(110, false), (240, true)] {
            let mut page = task();
            page.functions.truncate(1);
            page.prioritize_functions(350, None, |block| {
                let r = &block.entries[0].ranges[0];
                Ok(match (r.start, r.end) {
                    (4, 6) => (200, 0),
                    (1, 1) => (100, 0),
                    _ => (next, 0),
                })
            })?;
            assert_eq!(page.order[0] == (0, 4), promote);
        }
        Ok(())
    }

    #[test]
    fn protect_a_large_leading_statement_even_when_the_function_is_small() -> Result<()> {
        let mut page = task();
        page.functions.truncate(1);
        let original = page.order.clone();
        page.prioritize_functions(400, None, |block| {
            let r = &block.entries[0].ranges[0];
            Ok(if r.start == 4 && r.end == 6 {
                (150, 0)
            } else {
                (260, 0)
            })
        })?;
        assert_eq!(page.order, original);
        Ok(())
    }

    #[test]
    fn split_statements_reserve_every_independent_range() -> Result<()> {
        let mut page = task();
        page.functions.truncate(1);
        page.boundaries = vec![3, 5, 6, 8];
        let original = page.order.clone();
        let mut ranges = vec![];
        page.prioritize_functions(449, Some(200), |block| {
            let r = &block.entries[0].ranges[0];
            ranges.push((r.start, r.end));
            Ok(if r.start == 4 { (250, 60) } else { (100, 20) })
        })?;
        assert_eq!(ranges, [(4, 6), (1, 1), (7, 7)]);
        assert_eq!(page.order, original);
        Ok(())
    }

    #[test]
    fn after_a_costly_promotion_account_for_more_than_one_statement() -> Result<()> {
        for tokens in [None, Some(200)] {
            let mut page = task();
            page.functions.truncate(2);
            // After admitting 4..6 the next offer would leave room for
            // either remaining block alone but not the two together.
            page.prioritize_functions(900, tokens, |block| {
                let r = &block.entries[0].ranges[0];
                Ok(match (r.start, r.end) {
                    (4, 6) => (300, 80),
                    (1, 3) => (350, 70),
                    _ => (130, 30),
                })
            })?;
            assert_eq!(page.order, [4, 5, 6, 1, 7, 2, 3, 9].map(|n| (0, n)));
        }
        Ok(())
    }

    #[test]
    fn byte_only_promotions_ignore_unbounded_token_estimates() -> Result<()> {
        let mut page = task();
        page.prioritize_functions(1024, None, |_| Ok((180, usize::MAX)))?;
        assert_eq!(page.order, [4, 5, 6, 1, 2, 3, 7, 9].map(|n| (0, n)));
        Ok(())
    }

    #[test]
    fn rejected_promotions_reuse_only_identical_statement_ranges() -> Result<()> {
        let mut page = task();
        page.functions.truncate(2);
        page.order = [7, 4, 1, 2, 3, 9, 5, 6].map(|n| (0, n)).to_vec();
        page.boundaries = vec![1, 3, 5, 6, 8];
        let before = page.order.clone();
        let mut charged = Vec::new();
        page.prioritize_functions(400, None, |block| {
            let r = &block.entries[0].ranges[0];
            charged.push((r.start, r.end));
            Ok(if r.start == 7 { (210, 0) } else { (200, 0) })
        })?;
        assert_eq!(charged, [(4, 6), (7, 7), (1, 3)]);
        assert_eq!(page.order, before);
        Ok(())
    }

    #[test]
    fn promote_once_and_preserve_other_blocks_and_handles() -> Result<()> {
        let mut page = task();
        let before = page.page(0..page.lines())?.entries.remove(0);
        let mut charged = Vec::new();
        page.prioritize_functions(1024, Some(512), |block| {
            let r = &block.entries[0].ranges[0];
            charged.push((r.start, r.end));
            Ok((180, 60))
        })?;
        assert_eq!(charged, [(4, 6), (1, 1), (1, 3), (7, 7), (9, 9)]);
        assert_eq!(page.order, [4, 5, 6, 1, 2, 3, 7, 9].map(|n| (0, n)));
        assert_eq!(page.boundaries, [3, 6, 7, 8]);
        let after = page.page(0..page.lines())?.entries.remove(0);
        assert_eq!(serde_json::to_value(before)?, serde_json::to_value(after)?);
        Ok(())
    }

    #[test]
    fn shared_definition_can_exceed_a_split_but_not_the_wire_budget() -> Result<()> {
        for (bytes, tokens, accepted) in [
            (210, Some(70), true),
            (210, None, true),
            (209, None, false),
            (210, Some(69), false),
        ] {
            let mut page = task();
            page.functions.truncate(1);
            page.order = [6, 4, 5, 1, 7, 2, 3, 9].map(|n| (0, n)).to_vec();
            let before = page.order.clone();
            page.prioritize_functions(bytes, tokens, |_| Ok((210, 70)))?;
            if accepted {
                assert_eq!(&page.order[..3], &[(0, 4), (0, 5), (0, 6)]);
                assert_eq!(&page.order[3..], &before[3..]);
            } else {
                assert_eq!(page.order, before);
            }
        }
        Ok(())
    }

    #[test]
    fn partial_agreement_cannot_spend_another_statements_reservation() -> Result<()> {
        let mut page = task();
        page.functions.truncate(1);
        page.order.swap(0, 1);
        let before = page.order.clone();
        page.prioritize_functions(419, None, |_| Ok((210, 0)))?;
        assert_eq!(page.order, before);
        Ok(())
    }

    #[test]
    fn late_definition_must_fit_its_share_even_when_earlier_ones_were_skipped() -> Result<()> {
        for (bytes, tokens) in [(600, None), (1024, Some(180))] {
            let mut page = task();
            // The first two offers are too expensive. A third that would
            // fit the entire promotion pool cannot use it on its own.
            page.prioritize_functions(bytes, tokens, |block| {
                let r = &block.entries[0].ranges[0];
                Ok(if r.start == r.end {
                    (100, 30)
                } else if r.start == 2 {
                    (201, 61)
                } else {
                    (1024, 512)
                })
            })?;
            assert_eq!(page.order, task().order);
            page.prioritize_functions(bytes, tokens, |block| {
                let r = &block.entries[0].ranges[0];
                Ok(if r.start == r.end {
                    (100, 30)
                } else if r.start == 2 {
                    (200, 60)
                } else {
                    (1024, 512)
                })
            })?;
            assert_eq!(&page.order[..2], &[(0, 2), (0, 3)]);
        }
        Ok(())
    }

    #[test]
    fn check_both_shares_skip_oversize_and_keep_ranked_tail() -> Result<()> {
        for (bytes, tokens) in [(400, None), (1024, Some(120))] {
            let mut page = task();
            page.prioritize_functions(bytes, tokens, |block| {
                let r = &block.entries[0].ranges[0];
                Ok(if r.start == 4 && r.end == 6 {
                    (201, 61)
                } else {
                    (200, 60)
                })
            })?;
            assert_eq!(page.order, [1, 2, 3, 4, 7, 9, 5, 6].map(|n| (0, n)));
            assert_eq!(page.boundaries, [3, 4, 5, 6, 8]);
        }
        let mut page = task();
        page.prioritize_functions(1024, Some(100), |_| Ok((200, 51)))?;
        assert_eq!(page.order, task().order);
        assert_eq!(page.boundaries, task().boundaries);
        Ok(())
    }
}
