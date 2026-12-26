//! Only opted-in conditions and their approved wording may be scored on
//! loopback. The model never decides conflicts or permissions.
use super::Rule;
use rusqlite::Connection;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

const MAX_SHARED: usize = 3;
const MAX_CONDITIONS: usize = 24;
const MIN_COSINE: f32 = 0.62;

fn topic(rule: &Rule) -> String {
    if rule.topic.is_empty() {
        &rule.condition
    } else {
        &rule.topic
    }
    .to_lowercase()
}

// Decide precedence on all eligible grants, before matching. Splitting a task
// into several narrower searches must not unblock conflicting alternatives.
#[derive(Default)]
pub(crate) struct Decision {
    grouped: bool,
    summary: Option<String>,
    alternative: Option<String>,
}

impl Decision {
    pub(crate) fn consider(&mut self, grouped: bool, summary: &str) {
        if self.summary.is_none() || (grouped && !self.grouped) {
            self.summary = Some(summary.to_owned());
            self.grouped = grouped;
            self.alternative = None;
        } else if grouped == self.grouped && self.summary.as_deref() != Some(summary) {
            self.alternative.get_or_insert_with(|| summary.to_owned());
        }
    }

    pub(crate) fn overridden(&self, grouped: bool) -> bool {
        self.grouped && !grouped
    }

    pub(crate) fn disputed(&self) -> bool {
        self.alternative.is_some()
    }

    // Only shown to the local reviewer alongside the summary being reviewed.
    #[cfg(feature = "workbench")]
    pub(crate) fn compare_with(&self, current: &str) -> Option<&str> {
        self.summary
            .as_deref()
            .filter(|s| *s != current)
            .or(self.alternative.as_deref())
    }
}

fn resolve(rules: &[Rule]) -> impl Iterator<Item = &Rule> {
    let mut topics = BTreeMap::<String, Decision>::new();
    for rule in rules {
        topics
            .entry(topic(rule))
            .or_default()
            .consider(rule.group, &rule.content);
    }
    rules.iter().filter(move |r| {
        let decision = &topics[&topic(r)];
        !decision.disputed() && !decision.overridden(r.group)
    })
}

pub(super) fn choose(db: &Connection, rules: &[Rule], task: &str, semantic: bool) -> Vec<Rule> {
    rank(rules, task, semantic, |pending| {
        let settings = memora_model::Settings::read(db)?;
        score(settings.embedding, task, pending)
    })
}

fn rank(
    rules: &[Rule],
    task: &str,
    semantic: bool,
    infer: impl FnOnce(&[&Rule]) -> anyhow::Result<Vec<f32>>,
) -> Vec<Rule> {
    let lower = task.to_lowercase();
    let mut hits: Vec<(&Rule, f32)> = vec![];
    let mut pending = vec![];
    let mut exact = BTreeSet::new();
    for rule in resolve(rules) {
        let term = rule.condition.to_lowercase();
        if lower.match_indices(&term).any(|(start, _)| {
            let boundary = |c: char| c.is_ascii_alphanumeric();
            !term.is_ascii()
                || (!lower[..start].ends_with(boundary)
                    && !lower[start + term.len()..].starts_with(boundary))
        }) {
            exact.insert(&rule.content);
            hits.push((rule, 2.0));
        } else if semantic && rule.semantic {
            pending.push(rule);
        }
    }
    // Exact matches on independent topics rank ahead of inferred matches.
    // Never send redundant candidates to the model.
    pending.retain(|r| !exact.contains(&r.content));
    if exact.len() < MAX_SHARED
        && !pending.is_empty()
        && pending.len() <= MAX_CONDITIONS
        && task.len() <= 4096
        && !memora_storage::sensitive(task)
        && let Ok(scores) = infer(&pending)
    {
        hits.extend(
            pending
                .into_iter()
                .zip(scores)
                .filter(|(_, score)| *score >= MIN_COSINE),
        );
    }
    hits.sort_by(|(a, x), (b, y)| {
        y.total_cmp(x)
            .then_with(|| b.group.cmp(&a.group))
            .then(a.id.cmp(&b.id))
    });
    let mut seen = BTreeSet::new();
    hits.into_iter()
        .filter(|(r, _)| seen.insert(&r.content))
        .take(MAX_SHARED)
        .map(|(r, _)| r.clone())
        .collect()
}

// A client may include output instructions alongside the actual question.
// Embed both the whole task and up to three independent sentences in one batch.
fn score(port: u16, task: &str, pending: &[&Rule]) -> anyhow::Result<Vec<f32>> {
    let statements = pending
        .iter()
        .map(|r| format!("{} — {}", r.condition, r.content))
        .collect::<Vec<_>>();
    let mut inputs = vec![task];
    inputs.extend(
        task.split(['。', '！', '？', '\n', '?', '!'])
            .map(str::trim)
            .filter(|s| s.chars().count() >= 4 && *s != task)
            .take(3),
    );
    let count = inputs.len();
    for (rule, text) in pending.iter().zip(&statements) {
        inputs.extend([rule.condition.as_str(), text.as_str()]);
    }
    let client = memora_model::client_with_timeout(Duration::from_millis(750));
    let vectors = memora_model::encode(&client, port, &inputs)?;
    let (queries, conditions) = vectors.split_at(count);
    Ok(similarities(queries, conditions))
}

fn similarities(queries: &[memora_model::Unit], conditions: &[memora_model::Unit]) -> Vec<f32> {
    conditions
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[trigger, statement]| {
            queries
                .iter()
                .map(|query| {
                    let similarity = |v: &memora_model::Unit| {
                        query
                            .values()
                            .iter()
                            .zip(v.values())
                            .map(|(a, b)| a * b)
                            .sum::<f32>()
                    };
                    let a = similarity(trigger);
                    let b = similarity(statement);
                    // A generic term in one input alone is insufficient.
                    if a.min(b) < 0.5 { 0. } else { (a + b) * 0.5 }
                })
                .fold(0f32, f32::max)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: i64, condition: &str, content: &str) -> Rule {
        Rule {
            id,
            reference: id.to_string(),
            condition: condition.into(),
            content: content.into(),
            semantic: false,
            group: false,
            topic: String::new(),
        }
    }

    #[test]
    fn precedence_is_independent_of_search_terms_and_grant_order() {
        let db = Connection::open_in_memory().unwrap();
        let mut personal = rule(1, "signoff", "Use mock data");
        personal.topic = "Release".into();
        let mut team = rule(2, "release", "Use real data");
        team.group = true;
        let independent = rule(3, "review", "Check formatting");
        for mut rules in [
            vec![team.clone(), personal.clone()],
            vec![personal.clone(), team.clone()],
        ] {
            assert!(choose(&db, &rules, "signoff", false).is_empty());
            assert_eq!(
                choose(&db, &rules, "signoff release", false),
                [team.clone()]
            );
            rules.push(Rule {
                group: true,
                ..personal.clone()
            });
            rules.push(independent.clone());
            assert_eq!(
                choose(&db, &rules, "release review", true),
                std::slice::from_ref(&independent)
            );
        }
    }

    #[test]
    fn independent_rules_are_deduplicated_and_bounded() {
        let db = Connection::open_in_memory().unwrap();
        let rules = [
            rule(1, "one", "A"),
            rule(2, "two", "A"),
            rule(3, "three", "B"),
            rule(4, "four", "C"),
            rule(5, "five", "D"),
        ];
        let hits = choose(&db, &rules, "ONE two three four five", false);
        assert_eq!(hits.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 3, 4]);
    }

    #[test]
    fn only_unmatched_opted_in_rules_reach_the_model() {
        let semantic = |n, term, content| Rule {
            semantic: true,
            ..rule(n, term, content)
        };
        let rules = [
            rule(1, "install", "Use npm"),
            semantic(2, "install", "Use pnpm"),
            rule(3, "reply", "Answer in English"),
            semantic(4, "verify", "Use real data"),
            semantic(5, "release", "Use real data"),
            Rule {
                group: true,
                ..semantic(6, "review", "Review before merging")
            },
        ];
        let query = "release the update";
        let results = rank(&rules, query, true, |candidates| {
            assert_eq!(candidates.iter().map(|r| r.id).collect::<Vec<_>>(), [6]);
            Ok(vec![0.9])
        });
        assert_eq!(results, [rules[4].clone(), rules[5].clone()]);
        let exact = &rules[4..5];
        assert_eq!(
            rank(&rules, query, true, |_| anyhow::bail!("offline")),
            exact
        );
        assert_eq!(rank(&rules, query, false, |_| panic!()), exact);
        assert_eq!(
            rank(&rules, "release password=private", true, |_| panic!()),
            exact
        );
        let mut full = rules.to_vec();
        full.extend([
            rule(7, "the", "Conventional commits"),
            rule(8, "update", "Test on staging"),
        ]);
        assert_eq!(rank(&full, query, true, |_| panic!()).len(), 3);
    }

    #[test]
    fn semantic_match_requires_both_signals_in_the_same_sentence() {
        let vector = |x: f32, y: f32| {
            let mut v = vec![0.; memora_model::DIM];
            v[0] = x;
            v[1] = y;
            memora_model::Unit::new(v).unwrap()
        };
        let queries = [vector(0., 1.), vector(1., 0.)];
        let scores = similarities(
            &queries,
            &[
                vector(1., 0.),
                vector(1., 1.),
                vector(1., 0.),
                vector(0., 1.),
            ],
        );
        assert!(scores[0] > MIN_COSINE);
        assert_eq!(scores[1], 0.);
    }
}
