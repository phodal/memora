//! Fielded BM25 and reciprocal rank fusion. IDs are positions in the caller's
//! catalog. The caller owns the schemas, embedding service and execution policy.
use std::collections::{BTreeSet, HashMap};

pub const CANDIDATES: usize = 10;

#[derive(Default)]
pub struct Document {
    pub name: String,
    pub description: String,
    pub inputs: String,
    pub outputs: String,
    pub queries: Vec<String>,
}

impl Document {
    /// Embed distinct fields separately. Each document receives at most one
    /// dense vote, regardless of its field count or number of synthetic queries.
    pub fn passages(&self) -> Vec<String> {
        let mut passages = vec![format!("{} {}", self.name, self.description)];
        for (label, field) in [("Input", &self.inputs), ("Output", &self.outputs)] {
            if !field.is_empty() {
                passages.push(format!("{} {label}: {field}", self.name));
            }
        }
        passages.extend(self.queries.iter().cloned());
        passages
    }
}

#[derive(Default)]
struct Field(HashMap<String, Vec<(usize, f64)>>);

enum Evidence {
    Any,
    Hybrid,
    LexicalOnly,
}

pub struct Index {
    fields: Vec<Field>,
    expansions: Field,
    localized: Field,
    max_label_chars: usize,
    size: usize,
    min_cosine: f64,
}

fn tokens(text: &str) -> Vec<String> {
    let text = text.to_lowercase();
    let mut result = Vec::new();
    const STOP: &[&str] = &[
        "is", "it", "in", "of", "by", "to", "and", "or", "with", "from", "an", "on", "at", "for",
        "the", "this", "which", "what", "where", "how", "are", "my", "please", "only",
    ];
    for run in text.split(|c: char| !c.is_ascii_alphanumeric()) {
        if run.len() < 2 || STOP.contains(&run) {
            continue;
        }
        let word = if let Some(root) = run.strip_suffix("ies").filter(|r| r.len() > 2) {
            format!("{root}y")
        } else if run.len() > 3 && !["ss", "us", "is"].iter().any(|s| run.ends_with(s)) {
            run.strip_suffix('s').unwrap_or(run).to_owned()
        } else {
            run.to_owned()
        };
        result.push(word);
    }
    for run in text.split(|c: char| c.is_ascii() || !c.is_alphanumeric()) {
        for (a, b) in run.chars().zip(run.chars().skip(1)) {
            result.push(format!("{a}{b}"));
        }
    }
    result
}

impl Field {
    // A long translated noun alone can match several overlapping bigrams.
    // Require two distinct, non-overlapping whole terms in the same document.
    // Count only internal bigrams towards the existing lexical cutoff.
    fn matches(&self, query: &str, size: usize, max_chars: usize) -> Vec<(f64, usize)> {
        let mut matched = vec![Vec::new(); size];
        for (start, c) in query.char_indices() {
            if c.is_ascii() {
                continue;
            }
            for (offset, last) in query[start..].char_indices().take(max_chars).skip(1) {
                let end = start + offset + last.len_utf8();
                let term = &query[start..end];
                if let Some(postings) = self.0.get(term) {
                    for &(id, weight) in postings {
                        let seen = &mut matched[id];
                        if seen.last().is_none_or(|&(_, stop, _)| start >= stop)
                            && !seen.iter().any(|&(label, _, _)| label == term)
                        {
                            seen.push((term, end, weight));
                        }
                    }
                }
            }
        }
        matched
            .into_iter()
            .map(|labels| {
                let score = if labels.len() < 2 {
                    0.
                } else {
                    labels.iter().map(|(_, _, weight)| weight).sum()
                };
                let count = labels.iter().map(|(t, _, _)| t.chars().count() - 1).sum();
                (score, count)
            })
            .collect()
    }

    fn build(texts: impl Iterator<Item = Vec<String>>, weight: f64) -> Self {
        let mut postings = Self::default();
        let mut lengths = Vec::new();
        for (id, words) in texts.enumerate() {
            lengths.push(words.len());
            let mut tf = HashMap::new();
            for word in words {
                *tf.entry(word).or_insert(0.) += 1.;
            }
            for (word, count) in tf {
                postings.0.entry(word).or_default().push((id, count));
            }
        }
        let n = lengths.len() as f64;
        let avg = lengths.iter().sum::<usize>() as f64 / n.max(1.);
        for entries in postings.0.values_mut() {
            let idf = ((n + 1.) / (entries.len() as f64 + 0.5)).ln();
            for (id, tf) in entries {
                let norm = 1.2 * (0.25 + 0.75 * lengths[*id] as f64 / avg);
                *tf = weight * idf * *tf * 2.2 / (*tf + norm);
            }
        }
        postings
    }
}

pub type Ranking = Vec<(usize, f64)>;

fn top(mut ranking: Ranking) -> Ranking {
    let compare = |a: &(usize, f64), b: &(usize, f64)| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0));
    if ranking.len() > CANDIDATES {
        ranking.select_nth_unstable_by(CANDIDATES, compare);
        ranking.truncate(CANDIDATES);
    }
    ranking.sort_unstable_by(compare);
    ranking
}

impl Index {
    pub fn new(docs: &[Document]) -> Self {
        let fields = vec![
            Field::build(docs.iter().map(|d| tokens(&d.name)), 2.),
            Field::build(docs.iter().map(|d| tokens(&d.description)), 1.),
            Field::build(docs.iter().map(|d| tokens(&d.inputs)), 0.6),
            Field::build(docs.iter().map(|d| tokens(&d.outputs)), 0.6),
        ];
        Self {
            fields,
            expansions: Field::build(docs.iter().map(|d| tokens(&d.queries.join(" "))), 1.),
            localized: Field::default(),
            max_label_chars: 0,
            size: docs.len(),
            min_cosine: 0.70,
        }
    }

    /// Add a lower-weight lexical metadata field, aligned to the original
    /// document IDs. Its terms do not enter embedding requests or expansions.
    pub fn with_localizations(mut self, docs: &[String]) -> Self {
        assert_eq!(docs.len(), self.size);
        self.max_label_chars = docs
            .iter()
            .flat_map(|d| d.split_whitespace())
            .map(|s| s.chars().count())
            .max()
            .unwrap_or_default();
        self.localized = Field::build(
            docs.iter()
                .map(|d| d.split_whitespace().map(str::to_owned).collect()),
            0.55,
        );
        self
    }

    /// Set the global dense acceptance threshold, independent of lexical rank.
    pub fn with_min_cosine(mut self, min_cosine: f64) -> Self {
        self.min_cosine = min_cosine;
        self
    }

    /// Count documents with any lexical overlap, before confidence filters.
    /// Only used for local diagnostics. Never returns tool IDs or query text.
    pub fn overlap_count(&self, query: &str, localize: bool) -> usize {
        let mut seen = vec![false; self.size];
        for term in tokens(query) {
            for field in self.fields.iter().chain([&self.expansions]) {
                if let Some(entries) = field.0.get(&term) {
                    for &(id, _) in entries {
                        seen[id] = true;
                    }
                }
            }
        }
        if localize && !query.is_ascii() {
            for (flag, (_, count)) in seen.iter_mut().zip(self.localized.matches(
                query,
                self.size,
                self.max_label_chars,
            )) {
                *flag |= count > 0;
            }
        }
        seen.into_iter().filter(|x| *x).count()
    }

    /// Unfiltered top ten for offline ranking evaluation.
    pub fn bm25(&self, query: &str) -> Ranking {
        self.lexical(query, Evidence::Any, false)
    }

    fn lexical(&self, query: &str, evidence: Evidence, localize: bool) -> Ranking {
        let terms: BTreeSet<_> = tokens(query).into_iter().collect();
        // Require independent term evidence on short requests. Count each
        // word once even when it occurs in multiple fields of the same tool.
        let minimum = if matches!(evidence, Evidence::Any) {
            1
        } else {
            terms.len().min(3)
        };
        // Multiple synthetic phrases can accidentally cover unrelated requests.
        // With no independent ranker, demand two-thirds coverage when the
        // public definition alone would have failed the minimum.
        let threshold = if matches!(evidence, Evidence::LexicalOnly) {
            (terms.len() * 2).div_ceil(3)
        } else {
            minimum
        };
        let mut scores = vec![(0., 0, 0, None); self.size];
        for (i, term) in terms.into_iter().enumerate() {
            for (idx, field) in self.fields.iter().chain([&self.expansions]).enumerate() {
                if let Some(entries) = field.0.get(&term) {
                    for &(id, score) in entries {
                        let (sum, hits, native, last) = &mut scores[id];
                        *sum += score;
                        if *last != Some(i) {
                            *hits += 1;
                            if idx < self.fields.len() {
                                *native += 1;
                            }
                            *last = Some(i);
                        }
                    }
                }
            }
        }
        let labels = (localize && !query.is_ascii()).then(|| {
            self.localized
                .matches(query, self.size, self.max_label_chars)
        });
        top(scores
            .into_iter()
            .enumerate()
            .filter_map(|(id, (score, hits, native, _))| {
                // Do not count a translated term twice when the public
                // description already contains part of the translation.
                let (extra, count) = labels.as_ref().map_or((0., 0), |row| row[id]);
                let enough = hits >= minimum && (native >= minimum || hits >= threshold);
                let translated = extra > 0. && count >= minimum;
                (score > 0. && enough || translated).then_some((id, score + extra))
            })
            .collect())
    }

    /// Independent recall with a minimum cosine and relative lexical cutoff.
    /// RRF alone has no absolute relevance signal, including on unrelated input.
    pub fn search(&self, query: &str, dense: Option<&[f64]>) -> Ranking {
        self.search_localized(query, dense, false)
    }

    pub fn search_localized(&self, query: &str, dense: Option<&[f64]>, localize: bool) -> Ranking {
        let evidence = if dense.is_some_and(|s| s.len() == self.size) {
            Evidence::Hybrid
        } else {
            Evidence::LexicalOnly
        };
        let mut sparse = self.lexical(query, evidence, localize);
        if let Some(&(_, best)) = sparse.first() {
            sparse.retain(|&(_, score)| score >= best * 0.45);
        }
        self.fuse(sparse, dense)
    }

    /// Retain weak lexical candidates when a separate relevance judge is available.
    pub fn candidates(&self, query: &str, dense: Option<&[f64]>) -> Ranking {
        self.fuse(self.bm25(query), dense)
    }

    fn fuse(&self, sparse: Ranking, dense: Option<&[f64]>) -> Ranking {
        let Some(scores) = dense.filter(|s| s.len() == self.size) else {
            return sparse;
        };
        let semantic = top(scores
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, s)| (self.min_cosine..=1.).contains(&s))
            .collect());
        if semantic.is_empty() {
            return sparse;
        }
        let mut fused = HashMap::new();
        for list in [&sparse, &semantic] {
            let mut rank = 1;
            for (i, &(id, score)) in list.iter().enumerate() {
                if i > 0 && score != list[i - 1].1 {
                    rank = i + 1;
                }
                *fused.entry(id).or_default() += 1. / (60 + rank) as f64;
            }
        }
        top(fused.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localized_terms_are_independent_of_public_and_dense_fields() {
        let docs = [Document {
            name: "sample".into(),
            description: "知识".into(),
            ..Default::default()
        }];
        let index = Index::new(&docs).with_localizations(&["知识 关系图 关系 项目".into()]);
        assert!(
            index
                .search_localized("查询知识项目", None, true)
                .is_empty()
        );
        assert!(index.search_localized("关系图", None, true).is_empty());
        assert!(
            index
                .search_localized("知识项目关系", None, false)
                .is_empty()
        );
        assert_eq!(index.search_localized("知识项目关系", None, true)[0].0, 0);
        assert_eq!(docs[0].passages(), ["sample 知识"]);
    }

    #[test]
    fn fields_and_expansions_retrieve_independently() {
        let docs = [
            Document {
                name: "alpha".into(),
                inputs: "latitude".into(),
                outputs: "humidity".into(),
                queries: vec!["测量大气湿度".into()],
                ..Default::default()
            },
            Document {
                name: "beta".into(),
                description: "Fetch wind speed".into(),
                ..Default::default()
            },
        ];
        let index = Index::new(&docs);
        for q in ["latitude", "humidity", "大气湿度"] {
            assert_eq!(index.search(q, None)[0].0, 0);
        }
        assert_eq!(index.search("wind", None)[0].0, 1);
        assert!(index.search("unknown", Some(&[0.4, 0.2])).is_empty());
        assert_eq!(index.search("未匹配", Some(&[0.8, 0.9]))[0].0, 1);
        assert_eq!(index.search("wind", Some(&[0.99, 0.71]))[0].0, 1);
        assert_eq!(index.search("wind", Some(&[])), index.search("wind", None));
        assert!(Index::new(&[]).search("wind", Some(&[])).is_empty());
    }

    #[test]
    fn weak_expansion_overlap_requires_an_independent_judge() {
        let index = Index::new(&[Document {
            name: "alpha".into(),
            description: "collect visible items".into(),
            queries: vec!["red green blue".into()],
            ..Default::default()
        }]);
        let weak = "green blue red white gray";
        assert!(index.search(weak, None).is_empty());
        assert_eq!(index.search(weak, Some(&[])), index.search(weak, None));
        assert_eq!(index.candidates(weak, None)[0].0, 0);
        assert_eq!(index.search("red green blue white", None)[0].0, 0);
        assert_eq!(
            index.search("collect visible items near station", None)[0].0,
            0
        );
        assert_eq!(index.search("red green blue", None)[0].0, 0);
    }

    #[test]
    fn rrf_adds_dense_only_candidates_and_shares_tied_ranks() {
        let docs: Vec<_> = (0..20)
            .map(|i| Document {
                name: format!("tool_{i:02}"),
                ..Default::default()
            })
            .collect();
        let index = Index::new(&docs);
        let mut dense = [0.; 20];
        dense[16] = 0.95;
        dense[17] = 0.95;
        let hits = index.search("tool_01", Some(&dense));
        assert_eq!(hits.iter().map(|x| x.0).collect::<Vec<_>>(), [1, 16, 17]);
        assert_eq!(hits[1].1, hits[2].1);
        assert_eq!(index.search("tool", None).len(), CANDIDATES);
        assert_eq!(index.search("tool", None)[0].0, 0);
    }
}
