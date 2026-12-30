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
        q: &str,
        report: &str,
        allowed: &HashSet<String>,
        result: Option<&Results>,
        supplement: bool,
    ) -> Result<Vec<Seed>> {
        let expand_candidates = task_switch("MEMORA_TASK_CANDIDATE_EXPANSION");
        let assemble_cross_file = task_switch("MEMORA_TASK_CROSS_FILE_EVIDENCE");
        let lower = q.to_ascii_lowercase();
        let tests = ["test", "assert", "测试", "断言"]
            .iter()
            .any(|w| lower.contains(w));
        let mut terms = supplement::words(&lower);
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
                if assemble_cross_file && index.evidence_pool {
                    self.related(index, allowed, q, &mut seeds)?;
                }
                if expand_candidates {
                    self.expand(index, allowed, &mut seeds)?;
                }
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
        if supplement {
            self.pairs(&seeds, &terms, tests);
            self.chains(&seeds, &lower, tests);
            if expand_candidates && result.is_some_and(|r| !r.literal_only) {
                self.repair(index, q, report, &seeds, allowed)?;
                if focus::test_intent(&lower) {
                    self.assertion_paths(index, allowed, &lower)?;
                    self.diagnostics(&lower);
                }
            }
        }
        for seed in &seeds {
            self.granular(seed, &terms, tests);
        }
        Ok(seeds)
    }

    // Look for concrete uses of distinctive seed identifiers in already
    // verified files. This also covers unlinked fields and anonymous tests.
    fn pairs(&mut self, seeds: &[Seed], terms: &HashSet<String>, tests: bool) {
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
                let (role, bonus) = if tests && supplement::assertion(line) {
                    (Role::Test, 9.)
                } else if line.contains(" = ")
                    || line.contains(": true")
                    || line.contains(": false")
                {
                    (Role::Write, 4.)
                } else if line.contains("if ")
                    || line.contains("return ")
                    || line.contains("defer ")
                {
                    (Role::Read, 5.)
                } else if line.contains('(') {
                    (Role::Call, 1.)
                } else {
                    continue;
                };
                let score = score + bonus
                    - if !tests && supplement::test_file(&f.path) {
                        32.
                    } else {
                        0.
                    };
                matches.push(Seed {
                    file,
                    start: j + 1,
                    end: j + 1,
                    score: score - 7.,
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

    fn granular(&mut self, seed: &Seed, terms: &HashSet<String>, tests: bool) {
        let start = seed.start;
        let end = seed
            .end
            .min(self.files[seed.file].lines.len())
            .min(start + 127);
        if start == 0 || start > end {
            return;
        }
        let score = seed.score;
        let mut statements = vec![];
        for n in start..=end {
            let line = self.files[seed.file].lines[n - 1].trim();
            if line.is_empty() || line.starts_with("//") || line.starts_with('#') {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            let matched = identifiers(&lower)
                .filter(|s| terms.contains(*s))
                .count()
                .min(4);
            let role = if supplement::assertion(line) {
                Role::Test
            } else if line.contains(" = ") {
                Role::Write
            } else if line.contains('[') {
                Role::Read
            } else if n == start {
                seed.role
            } else {
                Role::Use
            };
            let value = matched * 4
                + usize::from(line.contains("return ") || line.starts_with("if ")) * 2
                + usize::from(tests && role == Role::Test) * 9
                + usize::from(matches!(role, Role::Read | Role::Write)) * 2;
            if value > 0 {
                statements.push((value, n, role));
            }
        }
        statements.sort_by_key(|&(v, n, _)| (std::cmp::Reverse(v), n));
        if end - start <= 24 {
            self.offer(seed, start, end, score + 6.);
        } else {
            self.offer(seed, start, start + 1, score - 3.);
            self.offer(seed, start, end, score - 24.);
        }
        for (v, n, role) in statements.into_iter().take(4) {
            let statement = Seed {
                symbol: seed.symbol.clone(),
                role,
                ..*seed
            };
            self.offer(&statement, n, n, score + v as f32);
            self.offer(
                &statement,
                n.saturating_sub(2).max(start),
                (n + 3).min(end),
                score + v as f32 - 5.,
            );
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
