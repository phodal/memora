use super::*;

pub(super) struct Seed {
    pub file: usize,
    pub start: usize,
    pub end: usize,
    pub symbol: String,
    pub origin: Origin,
    pub score: f32,
    pub confidence: f32,
    pub role: Role,
}

fn identifiers(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.len() >= 4)
}

impl Plan {
    pub(super) fn collect(
        &mut self,
        index: &CodeIndex<'_>,
        (q, report): (&str, &str),
        allowed: &HashSet<String>,
        result: Option<&Results>,
        supplement: bool,
        cache: &Layouts,
    ) -> Result<Vec<Seed>> {
        let lower = q.to_ascii_lowercase();
        let tests = focus::test_intent(&lower);
        let query_terms = supplement::words(&lower);
        let mut terms = query_terms.clone();
        let mut seeds = vec![];
        let mut pool = vec![];
        let requested = q
            .split(|c: char| c.is_whitespace() || "`'\"()[],，？?".contains(c))
            .collect::<HashSet<_>>();
        let mut named = allowed
            .iter()
            .filter(|p| requested.contains(p.as_str()))
            .collect::<Vec<_>>();
        named.sort();
        for path in named.into_iter().take(self.limit) {
            if let Some(i) = self.file(allowed, path, None)? {
                let lines = &self.files[i].lines;
                let n = lines
                    .iter()
                    .take(4096)
                    .enumerate()
                    .max_by_key(|(j, l)| {
                        (
                            identifiers(&l.to_ascii_lowercase())
                                .filter(|s| terms.contains(*s))
                                .count(),
                            std::cmp::Reverse(*j),
                        )
                    })
                    .map_or(1, |(j, _)| j + 1);
                seeds.push(Seed {
                    file: i,
                    start: n,
                    end: n + 60,
                    symbol: path.clone(),
                    origin: Origin::Explicit,
                    score: 200.,
                    confidence: 1.,
                    role: Role::Definition,
                });
            }
        }
        if let Some(r) = result {
            for (rank, h) in r.hits.iter().enumerate() {
                let loc = &h.location;
                let path = &loc.path;
                let hash = r.checked.get(path).and_then(|v| v.as_deref());
                if !r.literal_only && hash.is_none() {
                    continue;
                }
                let Some(file) = self.file(allowed, path, hash)? else {
                    continue;
                };
                let name = loc.name.rsplit("::").next().unwrap_or_default();
                if rank < 5 && name.len() >= 5 {
                    terms.insert(name.to_ascii_lowercase());
                }
                let companion = h.identifier.is_some() && rank >= 32;
                let score = if companion {
                    90.
                } else {
                    100. - (rank as f32).sqrt() * 11.
                };
                let role = if supplement::test_file(path) {
                    Role::Test
                } else {
                    Role::Definition
                };
                let origin = if companion {
                    Origin::Companion
                } else {
                    Origin::Search
                };
                let mut seed = Seed {
                    file,
                    start: loc.start,
                    end: loc.end,
                    symbol: name.into(),
                    origin,
                    score,
                    confidence: 1.,
                    role,
                };
                if loc.end.saturating_sub(loc.start) > 56 {
                    self.offer(&seed, loc.start, loc.start, score - 4.);
                    seed.start = h.snippet_start;
                    seed.end = h.snippet_end;
                }
                seeds.push(seed);
                pool.push(Candidate {
                    path: path.clone(),
                    start: h.snippet_start,
                    end: h.snippet_end,
                    via: "search".into(),
                    hash: hash.map(str::to_owned),
                });
            }
            if supplement && !r.literal_only {
                if index.evidence_pool {
                    self.related(index, allowed, q, &mut seeds)?;
                }
                self.expand(index, allowed, &mut seeds)?;
            }
        }
        if supplement {
            supplement::extend(
                index,
                q,
                result,
                allowed,
                &mut pool,
                &mut Navigation::default(),
            )?;
            for c in pool.into_iter().filter(|c| c.via != "search").take(12) {
                if let Some(file) = self.file(allowed, &c.path, c.hash.as_deref())? {
                    let test = c.via == "test_source";
                    seeds.push(Seed {
                        file,
                        start: c.start,
                        end: c.end,
                        symbol: c.path,
                        score: if test { 85. } else { 56. },
                        confidence: 0.7,
                        role: if test { Role::Test } else { Role::Use },
                        origin: Origin::Supplement,
                    });
                }
            }
        }
        // Reuse the same per-snapshot syntax as the later flow pass. An
        // unsupported or oversized file still supplies lexical evidence.
        let mut budget = 1024 * 1024;
        let layouts: HashMap<_, _> = self
            .files
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                let bytes = f.lines.iter().map(|s| s.len() + 1).sum::<usize>();
                if bytes > budget || !TrackedTree::supports(Path::new(&f.path)) {
                    return None;
                }
                budget -= bytes;
                Some((i, cache.get(f)))
            })
            .collect();
        if supplement {
            self.pairs(&seeds, &terms, tests, &layouts);
            self.chains(&seeds, &lower, tests);
            if result.is_some_and(|r| !r.literal_only) {
                self.repair(index, q, report, &seeds, allowed)?;
                if focus::test_intent(&lower) {
                    self.assertion_paths(index, allowed, &lower)?;
                    self.diagnostics(&lower);
                }
            }
        }
        for seed in &seeds {
            self.granular(
                seed,
                &query_terms,
                tests,
                layouts.get(&seed.file).map(AsRef::as_ref),
            );
        }
        Ok(seeds)
    }

    // Look for concrete uses of distinctive seed identifiers in already
    // verified files. This also covers unlinked fields and anonymous tests.
    fn pairs(
        &mut self,
        seeds: &[Seed],
        terms: &HashSet<String>,
        tests: bool,
        layouts: &HashMap<usize, std::sync::Arc<structural::Layout>>,
    ) {
        let mut clues = HashMap::new();
        for seed in seeds.iter().filter(|s| s.origin == Origin::Search).take(8) {
            let name = &seed.symbol;
            if name.len() >= 5 && terms.contains(&name.to_ascii_lowercase()) {
                clues.entry(name.as_str()).or_insert(seed.score);
            }
            let lines = &self.files[seed.file].lines;
            if let Some(block) = lines.get(seed.start.saturating_sub(1)..seed.end.min(lines.len()))
            {
                for line in block.iter().take(16) {
                    for word in identifiers(line)
                        .filter(|w| {
                            w.len() >= 6
                                && (w.contains('_') || w.chars().skip(1).any(char::is_uppercase))
                        })
                        .take(3)
                    {
                        clues.entry(word).or_insert(seed.score - 12.);
                    }
                }
            }
        }
        let mut matches = vec![];
        let mut budget = 512 * 1024usize;
        for (file, f) in self.files.iter().enumerate().take(12) {
            for (j, text) in f.lines.iter().enumerate() {
                budget = budget.saturating_sub(text.len() + 1);
                if budget == 0 {
                    break;
                }
                let line = text.trim();
                if line.starts_with("//") || line.starts_with('#') || line.len() > 512 {
                    continue;
                }
                let Some((name, score)) = identifiers(line)
                    .filter_map(|w| clues.get(w).map(|score| (w, *score)))
                    .max_by(|a, b| a.1.total_cmp(&b.1))
                else {
                    continue;
                };
                let role = if tests && supplement::assertion(line) {
                    Role::Test
                } else if let Some((role, _)) =
                    layouts.get(&file).and_then(|l| l.statement_at(j + 1))
                {
                    role
                } else {
                    continue;
                };
                // Test files still participate via direct hits. Expand incidental
                // uses in tests only when the request actually asks for tests.
                if !tests && supplement::test_file(&f.path) {
                    continue;
                }
                matches.push(Seed {
                    file,
                    start: j + 1,
                    end: j + 1,
                    score,
                    origin: Origin::Companion,
                    symbol: name.into(),
                    role,
                    confidence: 0.7,
                });
            }
        }
        matches.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut per_key = HashMap::new();
        for seed in matches
            .iter()
            .filter(|s| {
                let count = per_key.entry((&s.symbol, s.role, s.file)).or_insert(0);
                *count += 1;
                *count <= 3
            })
            .take(32)
        {
            self.offer(seed, seed.start, seed.end, seed.score);
            self.offer(
                seed,
                seed.start.saturating_sub(1).max(1),
                seed.end + 2,
                seed.score - 5.,
            );
        }
    }

    pub(super) fn offer(&mut self, seed: &Seed, start: usize, end: usize, score: f32) {
        let lines = &self.files[seed.file].lines;
        let end = end.min(lines.len());
        if start == 0 || start > end {
            return;
        }
        let body = &lines[start - 1..end];
        if body.iter().any(|l| l.len() > 2048) || body.iter().all(|l| l.trim().is_empty()) {
            return;
        }
        let cost = body.iter().map(|l| 1 + l.len() / 3).sum();
        self.items.push(Evidence {
            file: seed.file,
            start,
            end,
            symbol: seed.symbol.clone(),
            role: seed.role,
            origin: seed.origin,
            confidence: seed.confidence,
            score,
            cost,
        });
    }

    fn granular(
        &mut self,
        seed: &Seed,
        terms: &HashSet<String>,
        tests: bool,
        layout: Option<&structural::Layout>,
    ) {
        let start = seed.start;
        let end = seed.end.min(self.files[seed.file].lines.len());
        if start == 0 || start > end {
            return;
        }
        self.offer(seed, start, end, seed.score);
        if start == end || seed.score <= 0. {
            return;
        }
        self.offer(seed, start, start, seed.score);
        let mut statements = vec![];
        for n in start..=end {
            let line = self.files[seed.file].lines[n - 1].trim();
            if line.is_empty() || layout.is_some_and(|l| l.comment_at(n)) {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            let matched = identifiers(&lower)
                .filter(|s| terms.contains(*s))
                .collect::<HashSet<_>>()
                .len();
            let (role, last) = layout
                .and_then(|l| l.statement_at(n))
                .unwrap_or((Role::Use, n));
            let assertion = tests && supplement::assertion(line);
            if matched == 0 && !assertion {
                continue;
            }
            let role = if assertion { Role::Test } else { role };
            statements.push((matched + usize::from(assertion), n, last.min(end), role));
        }
        statements.sort_by_key(|&(count, n, ..)| (std::cmp::Reverse(count), n));
        // Only user terms provide independent evidence. A name inferred
        // from the ranking must not give its own search result another vote.
        let possible = (terms.len() + usize::from(tests)).max(1);
        for (matched, n, last, role) in statements.into_iter().take(self.limit) {
            let statement = Seed {
                symbol: seed.symbol.clone(),
                role,
                ..*seed
            };
            let support = seed.score * matched as f32 / possible as f32;
            self.offer(&statement, n, last, seed.score.hypot(support));
        }
    }
}

// A pair of independent anchors contributes its Euclidean norm. An
// uncertain edge transmits only its measured fraction of that support.
// Keep the best span per scoped fact, irrespective of repeated mentions.
#[derive(Default)]
pub(super) struct Facts {
    seeds: Vec<Seed>,
    slots: HashMap<(usize, usize, Role, String), usize>,
}

impl Facts {
    pub(super) fn record(&mut self, scope: usize, mut seed: Seed, support: [f32; 2]) {
        seed.score = support[0].hypot(support[1]) * seed.confidence;
        if !seed.score.is_finite() || seed.score <= 0. {
            return;
        }
        let key = (seed.file, scope, seed.role, seed.symbol.clone());
        match self.slots.entry(key) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(self.seeds.len());
                self.seeds.push(seed);
            }
            std::collections::hash_map::Entry::Occupied(e) => {
                let prev = &mut self.seeds[*e.get()];
                if seed.score > prev.score {
                    *prev = seed;
                }
            }
        }
    }
    pub(super) fn emit(mut self, plan: &mut Plan, limit: usize) {
        // A verified structural relation contributes one independent
        // vote at the RMS scale of direct hits, attenuated by confidence.
        let mut direct = std::collections::BTreeMap::new();
        for e in plan.items.iter().filter(|e| e.origin == Origin::Search) {
            let score = direct.entry((e.file, &e.symbol)).or_insert(0f32);
            *score = score.max(e.score);
        }
        if !direct.is_empty() {
            let scale = (direct.values().map(|v| v * v).sum::<f32>() / direct.len() as f32).sqrt();
            for s in &mut self.seeds {
                s.score = s.score.hypot(scale * s.confidence);
            }
        }
        self.seeds.sort_by(|a, b| b.score.total_cmp(&a.score));
        for s in self.seeds.into_iter().take(limit) {
            plan.offer(&s, s.start, s.end, s.score);
        }
    }
}
