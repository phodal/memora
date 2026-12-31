//! Local slices augment the regular MMR pool. Never carry a name or an
//! inferred binding between files. Each offer is checked like a search hit.
use super::*;
use tree_sitter::Node;

pub(super) struct Statement {
    pub(super) start: usize,
    end: usize,
    owner: usize,
    role: Role,
}

impl Statement {
    pub(super) fn read(node: Node<'_>, owner: usize) -> Option<Self> {
        let role = match node.kind() {
            "return_statement" | "return_expression" | "yield" | "yield_expression"
            | "throw_statement" | "raise_statement" | "break_expression" => Role::Use,
            "assert_statement" => Role::Test,
            "assignment"
            | "assignment_expression"
            | "assignment_statement"
            | "let_declaration"
            | "variable_declarator"
            | "short_var_declaration" => Role::Write,
            "call_expression" | "call" | "macro_invocation" | "method_invocation" => Role::Call,
            "for_statement" | "for_expression" | "match_expression" | "switch_statement" => {
                Role::Read
            }
            _ if node.child_by_field_name("condition").is_some() => Role::Read,
            _ => return None,
        };
        let start = node.start_position().row + 1;
        let last = node.end_position().row + 1;
        let end = if role == Role::Read || last > start + 5 {
            start
        } else {
            last
        };
        Some(Self {
            start,
            end,
            owner,
            role,
        })
    }
}

impl blocks::Layout {
    /// Prefer the enclosing statement to a nested call on the same line.
    /// The layout is in source order. Its line numbers refer to redacted text.
    pub(in crate::navigation::compact) fn statement_at(
        &self,
        line: usize,
    ) -> Option<(Role, usize)> {
        let i = self.statements.partition_point(|s| s.start < line);
        self.statements
            .get(i)
            .filter(|s| s.start == line)
            .map(|s| (s.role, s.end))
    }

    pub(in crate::navigation::compact) fn comment_at(&self, line: usize) -> bool {
        line.checked_sub(1)
            .and_then(|i| self.comments.get(i))
            .copied()
            .unwrap_or(false)
    }

    fn terminal(&self, line: usize) -> bool {
        if line == 0 {
            return false;
        }
        let i = self.statements.partition_point(|s| s.start < line);
        self.statements[i..]
            .iter()
            .take_while(|s| s.start == line)
            .any(|s| matches!(s.role, Role::Use | Role::Test))
    }

    // Backward edges recover definitions and enclosing guards. Forward
    // edges only reach terminal consumers, avoiding expansion of entire loops.
    fn slice(&self, anchor: usize, lines: &[String]) -> BTreeSet<usize> {
        let mut seen = BTreeSet::from([anchor]);
        let mut frontier = seen.clone();
        for _ in 0..2 {
            let mut next = BTreeSet::new();
            for &(from, to) in &self.links {
                if frontier.contains(&to) {
                    next.insert(from);
                }
                if frontier.contains(&from)
                    && to > 0
                    && to <= lines.len()
                    && (supplement::assertion(&lines[to - 1]) || self.terminal(to))
                {
                    next.insert(to);
                }
                if next.len() >= 6 {
                    break;
                }
            }
            next.retain(|n| !seen.contains(n));
            if next.is_empty() {
                break;
            }
            seen.extend(&next);
            frontier = next;
        }
        seen.remove(&anchor);
        seen
    }
}

impl Plan {
    // Repeated windows with the same score provide a single observation.
    pub(in crate::navigation::compact) fn strong_anchors(
        &self,
        origin: Origin,
        include_tests: bool,
    ) -> crate::search::UpperClass {
        let mut scores: Vec<_> = self
            .items
            .iter()
            .filter(|e| {
                e.origin == origin
                    && (origin == Origin::Search || e.start == e.end)
                    && (include_tests || e.role != Role::Test)
            })
            .map(|e| e.score)
            .collect();
        scores.sort_by(f32::total_cmp);
        scores.dedup();
        crate::search::upper_class(scores.into_iter())
    }

    pub(in crate::navigation::compact) fn statements(&mut self, cache: &Layouts, q: &str) {
        let lower = q.to_ascii_lowercase();
        let query = focus::query_terms(&lower);
        let direct = self.strong_anchors(Origin::Search, true);
        let related = self.strong_anchors(Origin::Companion, true);
        let mut anchors: Vec<_> = self
            .items
            .iter()
            .filter(|e| match e.origin {
                Origin::Companion if e.start == e.end => related.contains(Some(e.score)),
                Origin::Search => direct.contains(Some(e.score)),
                _ => false,
            })
            .collect();
        anchors.sort_by(|a, b| b.score.total_cmp(&a.score));
        let anchors_count = anchors.len();
        let mut additions = Vec::new();
        let mut seen = HashSet::new();
        let mut layouts = HashMap::new();
        let mut budget = 1024 * 1024;
        let flow = enabled("FLOW");
        for e in anchors.into_iter().take(36) {
            let f = &self.files[e.file];
            if !layouts.contains_key(&e.file) {
                let size = f.lines.iter().map(|l| l.len() + 1).sum::<usize>();
                if size > budget || layouts.len() >= 8 {
                    continue;
                }
                budget -= size;
            }
            let layout = layouts.entry(e.file).or_insert_with(|| cache.get(f));
            if e.start == 0 || e.start > f.lines.len() || layout.comments[e.start - 1] {
                continue;
            }
            let mut add = |start, end, role, score| {
                if seen.insert((e.file, start)) {
                    additions.push(Seed {
                        file: e.file,
                        start,
                        end,
                        role,
                        score,
                        origin: Origin::Companion,
                        symbol: e.symbol.clone(),
                        confidence: 1.,
                    });
                }
            };
            if flow {
                let slice = layout.slice(e.start, &f.lines);
                // Share the anchor's support across its data-flow neighbors.
                let score = e.score * e.confidence / (slice.len().max(1) as f32).sqrt();
                for n in slice {
                    let test = supplement::assertion(&f.lines[n - 1]);
                    let role = if test { Role::Test } else { Role::Use };
                    add(n, n, role, score);
                }
            }
            if e.role != Role::Definition && e.origin != Origin::Search {
                continue;
            }
            let named = query.contains(e.symbol.to_ascii_lowercase().as_str());
            let i = layout.statements.partition_point(|s| s.start < e.start);
            for s in layout.statements[i..].iter().take(64) {
                if s.start > e.end && s.owner > e.start {
                    break;
                }
                if s.owner != e.start {
                    continue;
                }
                if s.start == 0 || s.start > f.lines.len() {
                    continue;
                }
                let line = &f.lines[s.start - 1];
                let test = supplement::assertion(line);
                let matched = crate::search::terms(line)
                    .split_whitespace()
                    .filter(|w| query.contains(w))
                    .collect::<HashSet<_>>()
                    .len();
                if matched == 0 && !test && !matches!(s.role, Role::Use | Role::Read) {
                    continue;
                }
                let supported = matched + usize::from(named);
                let fraction = supported as f32 / (query.len() + usize::from(named)).max(1) as f32;
                let score = e.score.hypot(e.score * fraction);
                add(
                    s.start,
                    s.end,
                    if test { Role::Test } else { s.role },
                    score,
                );
            }
        }
        // Count each hit once. Multiple granular excerpts of the same
        // definition are alternative presentations of the same evidence.
        let mut locations = HashMap::<String, HashMap<usize, f32>>::new();
        for e in self.items.iter().filter(|e| e.origin == Origin::Search) {
            let score = locations
                .entry(e.symbol.clone())
                .or_default()
                .entry(e.file)
                .or_default();
            *score = score.max(e.score);
        }
        // A filename in the prompt can also anchor a binding when
        // the function itself is outside the first retrieval window.
        for (file, f) in self.files.iter().enumerate() {
            if layouts.len() < 8
                && !layouts.contains_key(&file)
                && Path::new(&f.path)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| query.contains(s))
            {
                let bytes = f.lines.iter().map(|l| l.len() + 1).sum::<usize>();
                if bytes <= budget {
                    budget -= bytes;
                    layouts.insert(file, cache.get(f));
                }
            }
        }
        let mut facts = candidates::Facts::default();
        let mut ordered = layouts.keys().copied().collect::<Vec<_>>();
        ordered.sort_unstable();
        for file in ordered {
            let layout = &layouts[&file];
            let f = &self.files[file];
            let local = Path::new(&f.path)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|w| query.contains(w));
            let mut scopes = HashMap::<usize, f32>::new();
            for e in self
                .items
                .iter()
                .filter(|e| e.file == file && e.origin == Origin::Search)
            {
                let score = scopes.entry(e.start).or_default();
                *score = score.max(e.score);
            }
            let foreign = |name: &str| {
                locations
                    .get(name)
                    .into_iter()
                    .flatten()
                    .filter_map(|(&i, &s)| (i != file).then_some(s))
                    .fold(0., f32::max)
            };
            for condition in &layout.conditions {
                let mut inputs = layout
                    .inputs(f, condition)
                    .filter_map(|w| locations.get(w)?.get(&file).map(|&v| (w, v)))
                    .collect::<Vec<_>>();
                inputs.sort_unstable_by_key(|v| v.0);
                inputs.dedup_by_key(|v| v.0);
                inputs.sort_by(|a, b| b.1.total_cmp(&a.1));
                let Some(&(name, other)) = inputs.first() else {
                    continue;
                };
                let Some(owner) = inputs.get(1).map(|p| p.1) else {
                    continue;
                };
                facts.record(
                    condition.owner,
                    Seed {
                        file,
                        start: condition.start,
                        end: condition.end,
                        role: Role::Read,
                        symbol: name.into(),
                        score: 0.,
                        origin: Origin::Companion,
                        confidence: 1.,
                    },
                    [owner, other],
                );
            }
            let used = layout
                .links
                .iter()
                .map(|&(from, _)| from)
                .collect::<HashSet<_>>();
            let controlled = layout
                .links
                .iter()
                .map(|&(_, to)| to)
                .collect::<HashSet<_>>();
            let by_file = self
                .items
                .iter()
                .filter(|e| e.file == file && e.origin == Origin::Search)
                .map(|e| e.score)
                .fold(0., f32::max);
            for &(n, a, b, owner, field) in &layout.bindings {
                let Some(name) = f.lines[n - 1].get(a..b) else {
                    continue;
                };
                let lexical = local
                    && crate::search::terms(name)
                        .split_whitespace()
                        .any(|w| query.contains(w));
                let Some(scope) = scopes
                    .get(&owner)
                    .copied()
                    .or_else(|| (lexical && controlled.contains(&n)).then_some(by_file))
                else {
                    continue;
                };
                if !field && !used.contains(&n) && !controlled.contains(&n) {
                    continue;
                }
                let other = if lexical {
                    locations
                        .iter()
                        .filter(|(s, _)| {
                            crate::search::terms(s).split_whitespace().any(|part| {
                                query.contains(part)
                                    && crate::search::terms(name)
                                        .split_whitespace()
                                        .any(|w| w == part)
                            })
                        })
                        .map(|(s, _)| foreign(s))
                        .fold(0., f32::max)
                } else {
                    foreign(name)
                };
                if !lexical && !(field && other > 0. && locations[name].contains_key(&file)) {
                    continue;
                }
                facts.record(
                    owner,
                    Seed {
                        file,
                        start: n,
                        end: n,
                        role: Role::Write,
                        symbol: name.into(),
                        score: 0.,
                        origin: Origin::Companion,
                        confidence: 1.,
                    },
                    [scope, other],
                );
            }
        }
        // Keep guards together with the next statement where they share a short span.
        for e in &mut self.items {
            if let Some(layout) = layouts.get(&e.file) {
                let i = layout.guards.partition_point(|&(_, n)| n < e.start);
                for &(start, next) in layout.guards[i..].iter().take_while(|&&(_, n)| n <= e.end) {
                    if e.start > start
                        && e.start <= next
                        && next <= e.end
                        && layout.cost(start, e.end) <= blocks::TARGET
                        && self.files[e.file].lines[start - 1..e.start - 1]
                            .iter()
                            .all(|l| l.len() <= 2048)
                    {
                        e.start = start;
                        e.cost = self.files[e.file].lines[start - 1..e.end]
                            .iter()
                            .map(|l| 1 + l.len() / 3)
                            .sum();
                    }
                }
            }
        }
        for e in self.items.iter().filter(|e| e.origin == Origin::Search) {
            let Some(layout) = layouts.get(&e.file) else {
                continue;
            };
            let f = &self.files[e.file];
            let i = layout.guards.partition_point(|&(_, n)| n < e.start);
            for &(start, next) in layout.guards[i..].iter().take_while(|&&(_, n)| n <= e.end) {
                if let Some((symbol, score)) = layout
                    .names(f, next, next)
                    .filter(|w| *w != e.symbol)
                    .filter_map(|w| Some((w, *locations.get(w)?.get(&e.file)?)))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                {
                    facts.record(
                        start,
                        Seed {
                            file: e.file,
                            start,
                            end: next,
                            role: Role::Read,
                            symbol: symbol.into(),
                            score: 0.,
                            origin: Origin::Companion,
                            confidence: 1.,
                        },
                        [e.score, score],
                    );
                }
            }
        }
        facts.emit(self, anchors_count);
        additions.sort_by(|a, b| b.score.total_cmp(&a.score));
        for seed in additions.iter().take(48) {
            self.offer(seed, seed.start, seed.end, seed.score);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sliced(path: &str, src: &str, anchor: usize) -> BTreeSet<usize> {
        let file = File {
            path: path.to_owned(),
            hash: "fixture".into(),
            lines: src.lines().map(str::to_owned).collect(),
        };
        Layouts::default().get(&file).slice(anchor, &file.lines)
    }

    #[test]
    fn links_two_hops_guards_and_assertions_but_not_another_function() {
        let src = "def f(a):\n    x = a + 1\n    if x:\n        y = x * 2\n        assert y\ndef g():\n    assert y";
        assert_eq!(sliced("a.py", src, 4), BTreeSet::from([2, 3, 5]));
        assert_eq!(sliced("a.py", src, 5), BTreeSet::from([2, 3, 4]));
    }

    #[test]
    fn handles_go_expression_lists_and_nested_js_scopes() {
        let src = "package a\nfunc f() int {\n x := 2\n if x > 0 {\n  return x\n }\n return 0\n}";
        assert_eq!(sliced("a.go", src, 5), BTreeSet::from([3, 4]));
        let src = "function f() {\n const x = 0;\n {\n const x = 1;\n return x;\n }\n}";
        assert_eq!(sliced("a.js", src, 5), BTreeSet::from([4]));
    }

    #[test]
    fn start_zero_cannot_underflow_or_index_before_the_first_line() {
        let src = "def f(a):\n    return a\n";
        let file = File {
            path: "a.py".into(),
            hash: "fixture".into(),
            lines: src.lines().map(str::to_owned).collect(),
        };
        let layout = Layouts::default().get(&file);
        assert!(!layout.terminal(0));
        let _ = layout.slice(0, &file.lines);
        assert_eq!(0usize.checked_sub(1), None);
    }
}
