//! Ephemeral, opt-in discovery. Keep only cluster indices and the digest of
//! the ordered inputs. Confirmation never calls a model inside a write lock.
use super::*;
use memora_model::{LlamaRerank, Rerank, Unit};
use std::time::{Duration, Instant};

const LIMIT: usize = 160;
const DEADLINE: Duration = Duration::from_secs(4);
const MIN_SIMILARITY: f32 = 0.63;
const MAX_EDGES: usize = 32;
const MIN_RELEVANCE: f32 = 1.50;

#[derive(Default, Serialize)]
pub(crate) struct Discovery {
    #[serde(skip)]
    pub(super) verification: super::verification::Verification,
    pub considered: usize,
    pub total: usize,
    pub unavailable: bool,
    #[serde(skip)]
    snapshot: Option<(blake3::Hash, Vec<Vec<usize>>)>,
}

pub(super) fn sample(mut pool: Vec<Evidence>) -> Vec<Evidence> {
    // Prefer recent statements, rotating among repositories. A busy
    // checkout should not consume the entire model budget.
    pool.sort_by_cached_key(|e| {
        // Recurring conditions and explicit instructions are stronger
        // candidates than a bare recent statement.
        let explicit = e.kind != "procedural" || !extract::claims(&e.quote, Mode::Exact).is_empty();
        (!explicit, std::cmp::Reverse(e.occurrence))
    });
    let mut counts = BTreeMap::new();
    let mut ordered = Vec::new();
    for e in pool {
        let index = counts.entry(e.repository.clone()).or_insert(0);
        ordered.push((*index, e));
        *index += 1;
    }
    ordered.sort_by_key(|(index, _)| *index);
    ordered.into_iter().take(LIMIT).map(|(_, e)| e).collect()
}

impl Discovery {
    pub(super) fn extend(
        &mut self,
        db: &Connection,
        pool: Vec<Evidence>,
        scan: bool,
        items: &mut Vec<Pattern>,
    ) -> Result<()> {
        self.total = pool.len();
        let pool = sample(pool);
        self.considered = pool.len();
        if pool.len() < 2 {
            self.snapshot = None;
            self.unavailable = false;
            return Ok(());
        }
        let settings = memora_model::Settings::read(db)?;
        // Project confirmation changes memory IDs, not the input vector
        // order. Every decision still rebuilds the full evidence digest.
        let inputs = pool
            .iter()
            .map(|e| {
                (
                    &e.repository,
                    e.occurrence,
                    e.document,
                    &e.agent,
                    &e.session,
                    &e.quote,
                )
            })
            .collect::<Vec<_>>();
        let digest = blake3::hash(&serde_json::to_vec(&(
            settings.embedding,
            settings.rerank,
            inputs,
        ))?);
        if self.snapshot.as_ref().is_none_or(|(d, _)| *d != digest) {
            self.snapshot = None;
            if !scan {
                return Ok(());
            }
            let Ok(groups) = infer(&settings, &pool) else {
                self.unavailable = true;
                return Ok(());
            };
            self.unavailable = false;
            self.snapshot = Some((digest, groups));
        }
        if let Some((_, groups)) = &self.snapshot {
            for group in groups {
                let members = group.iter().map(|&i| pool[i].clone()).collect();
                items.push(Pattern::cluster(members)?);
            }
        }
        Ok(())
    }
}

fn infer(settings: &memora_model::Settings, pool: &[Evidence]) -> Result<Vec<Vec<usize>>> {
    let start = Instant::now();
    let mut vectors = Vec::new();
    for chunk in pool.chunks(16) {
        let remaining = DEADLINE.saturating_sub(start.elapsed());
        ensure!(!remaining.is_zero(), "discovery deadline");
        let texts = chunk.iter().map(|e| e.quote.as_str()).collect::<Vec<_>>();
        vectors.extend(memora_model::encode(
            &memora_model::client_with_timeout(remaining),
            settings.embedding,
            &texts,
        )?);
    }
    groups(pool, &vectors, |a, b| {
        let remaining = DEADLINE.saturating_sub(start.elapsed());
        ensure!(!remaining.is_zero(), "discovery rerank deadline");
        let ranker = LlamaRerank::new(
            memora_model::client_with_timeout(remaining),
            settings.rerank,
        );
        Ok(ranker.rerank(a, &[b.to_owned()])?[0])
    })
}

fn numbers(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_numeric() && c != '.')
        .map(|n| n.trim_matches('.'))
        .filter(|n| !n.is_empty())
        .collect()
}

// Embeddings alone often rank contradictory instructions as close neighbors.
// Exclude negations, changed quantities, and near-identical templates with a
// single replacement. Remaining suggestions still require project review.
fn comparable(a: &str, b: &str) -> bool {
    if numbers(a) != numbers(b) || [a, b].iter().any(|s| extract::excluded(&s.to_lowercase())) {
        return false;
    }
    let prefix = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let suffix = a
        .chars()
        .rev()
        .zip(b.chars().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (prefix + suffix) * 4 < a.chars().count().max(b.chars().count()) * 3
}

fn groups(
    pool: &[Evidence],
    vectors: &[Unit],
    mut rerank: impl FnMut(&str, &str) -> Result<f32>,
) -> Result<Vec<Vec<usize>>> {
    let n = pool.len();

    let mut edges = vec![];
    for (i, a) in pool.iter().enumerate() {
        for (j, b) in pool[..i].iter().enumerate() {
            if a.repository == b.repository || (a.agent == b.agent && a.session == b.session) {
                continue;
            }
            let score = vectors[i]
                .values()
                .iter()
                .zip(vectors[j].values())
                .map(|(x, y)| x * y)
                .sum::<f32>();
            if score >= MIN_SIMILARITY && comparable(&a.quote, &b.quote) {
                edges.push((score, i, j));
            }
        }
    }
    // Complete linkage prevents A~B~C chains from grouping A with an
    // unsupported C, including a second checkout of A's repository.
    edges.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut links = vec![];
    for (_, i, j) in edges.into_iter().take(MAX_EDGES) {
        let (left, right) = (&pool[i].quote, &pool[j].quote);
        // The longer statement can contain a constraint missing from
        // the shorter one. Require relevance in both directions.
        if rerank(left, right)? < MIN_RELEVANCE || rerank(right, left)? < MIN_RELEVANCE {
            continue;
        }
        links.push((i, j));
    }
    Ok(complete_link(n, links))
}

pub(super) fn complete_link(n: usize, links: Vec<(usize, usize)>) -> Vec<Vec<usize>> {
    let mut owner = (0..n).collect::<Vec<_>>();
    let mut components = (0..n).map(|i| vec![i]).collect::<Vec<_>>();
    let mut confirmed = vec![vec![false; n]; n];
    for &(i, j) in &links {
        confirmed[i][j] = true;
        confirmed[j][i] = true;
    }
    for (i, j) in links {
        let (a, b) = (owner[i], owner[j]);
        if a != b
            && components[a]
                .iter()
                .all(|&x| components[b].iter().all(|&y| confirmed[x][y]))
        {
            for member in std::mem::take(&mut components[b]) {
                owner[member] = a;
                components[a].push(member);
            }
        }
    }
    components.into_iter().filter(|g| g.len() > 1).collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::library::patterns) fn source(id: i64, quote: &str) -> Evidence {
        Evidence {
            project: id.to_string(),
            repository: id.to_string().into(),
            workspace: id,
            agent: "test".into(),
            path: String::new(),
            position: String::new(),
            occurrence: id,
            quote: quote.into(),
            document: id,
            memory: None,
            version: None,
            session: id.to_string(),
            kind: "procedural".into(),
        }
    }

    fn vector() -> Unit {
        Unit::new(vec![1.; memora_model::DIM]).unwrap()
    }

    #[test]
    fn similar_topic_is_not_enough_for_a_cluster() -> Result<()> {
        let mut pool = [
            source(1, "Always reserve an extra seat"),
            source(2, "Keep a spare chair available"),
        ];
        let vectors = [vector(), vector()];
        assert!(
            groups(&pool, &vectors, |a, _| Ok(if a.starts_with("Always") {
                0.
            } else {
                5.
            }))?
            .is_empty()
        );
        assert_eq!(groups(&pool, &vectors, |_, _| Ok(5.))?, [vec![1, 0]]);
        assert!(groups(&pool, &vectors, |_, _| anyhow::bail!("offline")).is_err());
        pool[1].session = pool[0].session.clone();
        assert!(groups(&pool, &vectors, |_, _| panic!())?.is_empty());
        pool[1].session = "other".into();
        pool[1].repository = pool[0].repository.clone();
        assert!(groups(&pool, &vectors, |_, _| panic!())?.is_empty());
        Ok(())
    }

    #[test]
    fn a_shared_neighbor_cannot_bridge_two_incompatible_statements() -> Result<()> {
        let pool = [
            source(1, "每次开会前先分发议程"),
            source(2, "请在会前发放议程并预订房间"),
            source(3, "提前预约会议室"),
        ];
        let vectors = [vector(), vector(), vector()];
        let linked = groups(&pool, &vectors, |a, b| {
            Ok(if a.contains('并') || b.contains('并') {
                5.
            } else {
                0.
            })
        })?;
        assert_eq!(linked.len(), 1);
        assert_eq!(linked[0].len(), 2);
        assert!(linked[0].contains(&1));
        Ok(())
    }

    #[test]
    fn withholds_opposites_and_different_quantities_before_reranking() {
        assert!(!comparable("Post 2 copies", "Please distribute 3 copies"));
        assert!(!comparable("必须事先确认预订", "不得提前确认预约"));
        assert!(!comparable(
            "Always choose paper type A for the report",
            "Always choose paper type B for the report"
        ));
    }

    #[test]
    fn sample_rotates_between_repositories_with_many_turns() {
        let mut pool = vec![source(1, "Please record each receipt")];
        for id in 2..=LIMIT + 20 {
            let mut e = source(id as i64, "Please keep the receipt");
            e.repository = "busy".into();
            pool.push(e);
        }
        let selected = sample(pool);
        assert_eq!(selected.len(), LIMIT);
        assert!(selected[..2].iter().any(|e| e.occurrence == 1));
    }
}
