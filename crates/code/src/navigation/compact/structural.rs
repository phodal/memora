//! BM25 over the request's verified block corpus. No repository-specific
//! vocabulary, stemming rules, or intent-dependent line weights.
use super::{candidates::Seed, *};
pub(super) const BLOCK_LIMIT: usize = 256;
mod anchors;
mod blocks;
mod flow;
mod rank;
mod statements;
pub(in crate::navigation) use blocks::{Layout, Layouts};

/// Link only two resolved sites in the same caller with an observed
/// local dependency. Calls sharing a line are ambiguous at line precision.
pub(super) fn coupled(
    cache: &Layouts,
    file: &File,
    sites: &HashMap<usize, Option<usize>>,
    leading_caller: bool,
) -> BTreeSet<usize> {
    // Traverse call *sites*, not symbol names or target ranks. Two calls
    // to the same procedure can belong to disjoint data-flow chains.
    let mut edges = HashMap::<usize, Vec<usize>>::new();
    let layout = cache.get(file);
    for &(a, b) in &layout.links {
        if sites.get(&a).is_some_and(Option::is_some) && sites.get(&b).is_some_and(Option::is_some)
        {
            edges.entry(a).or_default().push(b);
            edges.entry(b).or_default().push(a);
        }
    }
    let mut result = BTreeSet::new();
    while let Some(&start) = edges.keys().next() {
        let mut todo = vec![start];
        let mut targets = BTreeSet::new();
        while let Some(n) = todo.pop() {
            if let Some(adj) = edges.remove(&n) {
                targets.extend(sites[&n]);
                todo.extend(adj);
            }
        }
        // An incidental caller must link the two leading candidates.
        if leading_caller || (targets.contains(&0) && targets.contains(&1)) {
            result.extend(targets);
        }
    }
    result
}

pub(super) fn initializers(cache: &Layouts, src: &File, owner: &str, field: &str) -> Vec<usize> {
    cache
        .get(src)
        .initializers
        .get(&(owner.into(), field.into()))
        .cloned()
        .unwrap_or_default()
}

pub(super) fn tuple_receiver(
    cache: &Layouts,
    src: &File,
    owner: &str,
    site: (usize, usize),
) -> Option<String> {
    let l = cache.get(src);
    l.tuples
        .get(&(owner.into(), *l.projections.get(&site)?))
        .filter(|ty| !ty.is_empty())
        .cloned()
}

/// A passage boundary may bisect an explicitly requested branch. Cover
/// its true arm, not the following alternatives or enclosing function.
pub(super) fn branch(
    cache: &Layouts,
    file: &File,
    owner: usize,
    requested: &HashSet<&str>,
) -> Option<(usize, usize)> {
    let layout = cache.get(file);
    let mut ranges = layout
        .conditions
        .iter()
        .filter(|c| c.owner == owner && c.consequence > c.end && c.consequence <= file.lines.len())
        .filter(|c| layout.inputs(file, c).any(|name| requested.contains(name)))
        .map(|c| (c.start, c.consequence));
    let range = ranges.next()?;
    ranges.next().is_none().then_some(range)
}

// Index once per file when packing many statements from a single page.
pub(super) fn guard_ends(cache: &Layouts, src: &File) -> HashMap<usize, usize> {
    let mut ends = HashMap::new();
    for condition in &cache.get(src).conditions {
        ends.entry(condition.start).or_insert(condition.end);
    }
    ends
}

fn compact_tests(lower: &str) -> bool {
    supplement::wants_tests(lower)
        || lower.contains("assert")
        || lower.split_whitespace().any(|s| {
            let s = s.trim_matches(|c: char| !c.is_alphanumeric());
            s.contains('.') && !s.contains('/') && Path::new(s).extension().is_some()
        })
}

pub(super) fn enabled(stage: &str) -> bool {
    std::env::var(format!("MEMORA_EVIDENCE_{stage}")).as_deref() != Ok("0")
}

fn tokens(text: &str) -> String {
    let mut result = crate::search::terms(text);
    // Keep the exact spelling of compound identifiers alongside their parts.
    for word in text.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if word.contains('_') || word.chars().skip(1).any(char::is_uppercase) {
            result.push(' ');
            result.push_str(&word.to_ascii_lowercase());
        }
    }
    result
}

struct Block {
    pub evidence: Evidence,
    counts: Vec<(usize, usize)>,
    length: usize,
}

#[derive(Default)]
struct Corpus {
    query: HashMap<String, usize>,
    df: Vec<usize>,
    blocks: Vec<Block>,
    links: Vec<(usize, usize)>,
    total: usize,
}

impl Corpus {
    fn new(q: &str) -> Self {
        let mut corpus = Self::default();
        for term in tokens(q).split_whitespace().filter(|t| t.len() <= 128) {
            let i = corpus.query.len();
            corpus.query.entry(term.to_owned()).or_insert(i);
        }
        corpus.df.resize(corpus.query.len(), 0);
        corpus
    }
    fn add(&mut self, evidence: Evidence, body: &[String]) {
        let mut counts = std::collections::BTreeMap::new();
        let mut length = 0;
        for term in tokens(&body.join("\n")).split_whitespace() {
            length += 1;
            if let Some(&i) = self.query.get(term) {
                *counts.entry(i).or_insert(0usize) += 1;
            }
        }
        // A sparse, ordered histogram keeps late query terms and makes
        // floating-point accumulation deterministic across requests.
        for &i in counts.keys() {
            self.df[i] += 1;
        }
        self.total += length;
        self.blocks.push(Block {
            evidence,
            counts: counts.into_iter().collect(),
            length,
        });
    }

    fn finish(mut self, tests: bool) -> Vec<Block> {
        let n = self.blocks.len() as f32;
        let average = self.total.max(1) as f32 / n.max(1.);
        let idf = self
            .df
            .iter()
            .map(|&df| ((n + 1.) / (df as f32 + 0.5)).ln())
            .collect::<Vec<_>>();
        let mut scores = vec![];
        for b in &self.blocks {
            let norm = 1.2 * (0.25 + 0.75 * b.length as f32 / average);
            scores.push(
                b.counts
                    .iter()
                    .map(|&(i, tf)| idf[i] * 2.2 * tf as f32 / (tf as f32 + norm))
                    .sum::<f32>(),
            );
        }
        let peak = scores
            .iter()
            .copied()
            .fold(0f32, f32::max)
            .max(f32::EPSILON);
        let test_fraction = self
            .blocks
            .iter()
            .filter(|b| b.evidence.role == Role::Test)
            .count() as f32
            / n.max(1.);
        for (b, score) in self.blocks.iter_mut().zip(scores) {
            b.evidence.score += score / peak;
            if !tests && b.evidence.role == Role::Test {
                // Test bodies also reference production identifiers. Discount
                // their frequency in proportion to the size of that partition.
                b.evidence.score *= test_fraction.sqrt();
            }
        }
        // Freeze the frontier: an edge can transfer relevance only once.
        let base = self
            .blocks
            .iter()
            .map(|b| b.evidence.score)
            .collect::<Vec<_>>();
        for (a, b) in self.links {
            for (x, y) in [(a, b), (b, a)] {
                self.blocks[x].evidence.score = self.blocks[x].evidence.score.max(base[y] / 2.);
            }
        }
        self.blocks.retain(|b| b.evidence.score > 0.);
        self.blocks
            .sort_by(|a, b| b.evidence.score.total_cmp(&a.evidence.score));
        self.blocks.truncate(BLOCK_LIMIT);
        self.blocks
    }
}

impl Plan {
    pub(super) fn structural_order(
        &mut self,
        index: &CodeIndex<'_>,
        cache: &Layouts,
        seeds: &[Seed],
        query: (&str, &str),
        rerank: bool,
        boundaries: &mut Vec<usize>,
    ) -> Vec<(usize, usize)> {
        let mut blocks = self.structural_blocks(cache, query.1, seeds);
        #[cfg(feature = "local-model")]
        if rerank
            && std::env::var("MEMORA_EVIDENCE_RERANK").as_deref() == Ok("1")
            && let Ok(settings) = memora_model::Settings::read(index.db)
        {
            let model = memora_model::LlamaRerank::new(memora_model::client(5), settings.rerank);
            self.rerank_blocks(query.0, &mut blocks, &model);
        }
        #[cfg(not(feature = "local-model"))]
        let _ = (index, rerank);

        if task::trace_enabled() {
            self.trace_items
                .extend(blocks.iter().map(|b| b.evidence.clone()));
        }
        self.select_blocks(&mut blocks, boundaries, enabled("MMR"))
    }

    // The same verified, disjoint syntax blocks are useful as a lexical
    // channel in the default task planner. Use only their own BM25 evidence
    // here. Search priors have already entered the planner through collect.
    pub(super) fn focus_blocks(&mut self, cache: &Layouts, q: &str) {
        let scale = self.search_scale();
        if scale == 0. {
            return;
        }
        // Repeated assignments and logging can produce many equivalent
        // blocks. Only the highest-ranked block for a given set of query
        // terms and syntactic role earns a lexical vote in each file.
        let mut seen = HashSet::new();
        for block in self.structural_blocks(cache, q, &[]) {
            let mut e = block.evidence;
            let terms: Vec<_> = block.counts.iter().map(|(term, _)| *term).collect();
            if !seen.insert((e.file, e.role, terms)) {
                continue;
            }
            let f = &self.files[e.file];
            e.score *= scale;
            // The default MMR pass subtracts line costs in UTF-8 byte units.
            e.cost = f.lines[e.start - 1..e.end]
                .iter()
                .map(|l| 1 + l.len() / 3)
                .sum();
            self.items.push(e);
        }
    }

    fn structural_blocks(&self, cache: &Layouts, q: &str, seeds: &[Seed]) -> Vec<Block> {
        let mut corpus = Corpus::new(q);
        let ast = enabled("AST");
        let flow = enabled("FLOW");
        let mut budget = 2 * 1024 * 1024;
        for (file, f) in self.files.iter().enumerate() {
            let size = f.lines.iter().map(|l| l.len() + 1).sum::<usize>();
            if size > budget {
                continue;
            }
            budget -= size;
            let layout = cache.get(f);
            let mut at = vec![None; f.lines.len() + 1];
            let single;
            let chunks = if ast {
                &layout.chunks
            } else {
                single = (1..=f.lines.len()).map(|i| (i, i)).collect();
                &single
            };
            let mut local = seeds.iter().filter(|s| s.file == file).collect::<Vec<_>>();
            let mut tests = vec![false; f.lines.len() + 1];
            let test_file = supplement::test_file(&f.path);
            for seed in &local {
                if seed.role == Role::Test && seed.origin == Origin::Companion {
                    tests[seed.start..=seed.end].fill(true);
                }
            }
            local.retain(|s| s.score > 0.);
            for &(start, end) in chunks {
                let body = &f.lines[start - 1..end];
                if layout.comments[start - 1..end].iter().all(|&c| c)
                    || body.iter().all(|s| s.trim().is_empty())
                    || body.iter().any(|s| s.len() > 2048)
                {
                    continue;
                }
                let seed = local
                    .iter()
                    .copied()
                    .filter(|s| s.start <= end && start <= s.end)
                    .max_by(|a, b| a.score.total_cmp(&b.score));
                let prior = seed.map_or(0., |s| {
                    // Distribute a symbol's vote across its constituent blocks.
                    let size = layout.cost(s.start.max(1), s.end.min(f.lines.len()));
                    s.score / (size.div_ceil(blocks::TARGET).max(1) as f32).sqrt()
                });
                let e = Evidence {
                    file,
                    start,
                    end,
                    score: prior,
                    cost: layout.cost(start, end),
                    origin: seed.map_or(Origin::Companion, |s| s.origin),
                    role: if tests[start]
                        || test_file
                        || layout.tests[start - 1..end].iter().any(|&t| t)
                    {
                        Role::Test
                    } else if seeds.is_empty() {
                        layout.statement_at(start).map_or(Role::Use, |s| s.0)
                    } else {
                        seed.map_or(Role::Use, |s| s.role)
                    },
                    confidence: seed.map_or(1., |s| s.confidence),
                    symbol: seed.map_or_else(String::new, |s| s.symbol.clone()),
                };
                at[start..=end].fill(Some(corpus.blocks.len()));
                corpus.add(e, body);
            }
            if flow {
                for &(a, b) in &layout.links {
                    if let (Some(&Some(x)), Some(&Some(y))) = (at.get(a), at.get(b))
                        && x != y
                    {
                        corpus.links.push((x, y));
                    }
                }
            }
        }
        corpus.finish(compact_tests(q))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_terms_are_kept_for_structural_ranking() {
        let query = (0..180)
            .map(|n| format!("field{n}"))
            .collect::<Vec<_>>()
            .join(" ");
        let corpus = Corpus::new(&query);
        assert_eq!(corpus.query.len(), 180);
        assert!(corpus.query.contains_key("field179"));
    }

    #[test]
    fn shares_segmentation_and_preserves_compound_names() {
        let c = Corpus::new("读取缓存 loadRecord record_id");
        for key in [
            "读取",
            "缓存",
            "load",
            "record",
            "id",
            "loadrecord",
            "record_id",
        ] {
            assert!(c.query.contains_key(key), "{key}");
        }
    }

    #[cfg(feature = "local-model")]
    #[test]
    fn block_reranker_uses_original_query_and_rejects_partial_or_invalid_scores() {
        struct Fake(Vec<f32>);
        impl memora_model::Rerank for Fake {
            fn rerank(&self, q: &str, docs: &[String]) -> Result<Vec<f32>> {
                assert_eq!(q, "查询");
                assert_eq!(docs, ["a.rs\nfn first() {}", "a.rs\nfn second() {}"]);
                Ok(self.0.clone())
            }
        }
        let p = Plan {
            head: None,
            id: String::new(),
            project: ".".into(),
            files: vec![File {
                path: "a.rs".into(),
                hash: "a".into(),
                lines: vec!["fn first() {}".into(), "fn second() {}".into()],
            }],
            items: vec![],
            trace_items: vec![],
            limit: 1,
            semantic: false,
            offline: false,
        };
        let mut blocks = p.structural_blocks(&Layouts::default(), "first second", &[]);
        let scores = |blocks: &[Block]| blocks.iter().map(|b| b.evidence.score).collect::<Vec<_>>();
        let initial = scores(&blocks);
        for scores_in in [vec![0.], vec![f32::NAN, 1.], vec![1., 1.]] {
            p.rerank_blocks("查询", &mut blocks, &Fake(scores_in));
            assert_eq!(scores(&blocks), initial);
        }
        p.rerank_blocks("查询", &mut blocks, &Fake(vec![0., 1.]));
        assert_eq!(
            p.select_blocks(&mut blocks, &mut vec![], false),
            [(0, 2), (0, 1)]
        );
    }
}

#[cfg(test)]
mod dependency_tests {
    use super::*;

    fn example(text: &str) -> File {
        File {
            path: "example.py".into(),
            hash: digest(text),
            lines: text.lines().map(String::from).collect(),
        }
    }

    #[test]
    fn only_link_resolved_calls_using_the_same_value() {
        let file = example(
            "def work():\n    data = read()\n    log()\n    store(data)\n    data = reset()\n    flush(data)",
        );
        let cache = Layouts::default();
        let mut sites = HashMap::from([(2, Some(0)), (3, Some(1)), (4, Some(2)), (6, Some(3))]);
        assert_eq!(coupled(&cache, &file, &sites, true), BTreeSet::from([0, 2]));
        assert!(coupled(&cache, &file, &sites, false).is_empty());
        sites.insert(4, None);
        assert!(coupled(&cache, &file, &sites, true).is_empty());
    }

    #[test]
    fn same_callee_does_not_join_unrelated_chains() {
        let file = example(
            "def work():\n    raw = read()\n    value = parse(raw)\n    store(value)\n    other = parse(fallback)\n    log(other)",
        );
        let sites = HashMap::from([
            (2, Some(0)),
            (3, Some(1)),
            (4, Some(2)),
            (5, Some(1)),
            (6, Some(3)),
        ]);
        let cache = Layouts::default();
        assert_eq!(
            coupled(&cache, &file, &sites, false),
            BTreeSet::from([0, 1, 2])
        );
        assert_eq!(
            coupled(&cache, &file, &sites, true),
            BTreeSet::from([0, 1, 2, 3])
        );
    }

    #[test]
    fn conditional_evidence_stops_before_else_and_respects_owners() {
        let text = format!(
            "def walk():\n    if config.allow_empty:\n{}    else:\n        stop()\n",
            "        emit(value)\n".repeat(24)
        );
        let file = example(&text);
        let names = HashSet::from(["allow_empty"]);
        let cache = Layouts::default();
        assert_eq!(branch(&cache, &file, 1, &names), Some((2, 26)));
        assert_eq!(branch(&cache, &file, 2, &names), None);
        assert_eq!(branch(&cache, &file, 1, &HashSet::from(["emit"])), None);
    }
}
