//! One bounded, optional cross-encoder pass for near misses. Only the
//! task text and already eligible, opted-in grant text go to loopback.
use super::{
    Rule,
    matching::MIN_COSINE,
    queries::{Inputs, Script, excluded, script},
    vectors,
};
use memora_model::{LlamaRerank, Rerank, client_with_timeout};
use std::time::{Duration, Instant};

const MAX_CANDIDATES: usize = 3;
const MAX_WAIT: Duration = Duration::from_millis(150);

struct Candidate {
    index: usize,
    strength: f32,
    weak: bool,
}

#[derive(Default)]
pub(super) struct Pool {
    covered: bool,
    actionable: bool,
    candidates: Vec<Candidate>,
}

// Compare only documents and query text from the same embedding input.
// A client sometimes appends output instructions after the question mark.
pub(super) fn pick<'a>(
    task: &'a str,
    inputs: &Inputs<'a>,
    mut pools: Vec<Pool>,
    scores: &[f32],
) -> Option<(&'a str, Pool)> {
    let usable = |q: &str| script(q) != Script::Other && !excluded(q);
    if scores.iter().all(|s| *s < MIN_COSINE) {
        let question = task
            .split_inclusive(['？', '?', '。', '!', '！', '\n'])
            .next()?;
        let first = if question.ends_with(['？', '?']) && task.matches(['？', '?']).count() == 1 {
            inputs.raw[..inputs.sentence_count]
                .iter()
                .position(|q| *q == question)
        } else {
            None
        };
        let query = first.map_or(task, |i| inputs.raw[i]);
        let pool = pools.swap_remove(first.unwrap_or(0));
        return (pool.actionable && usable(query)).then_some((query, pool));
    }
    // Don't revisit an accepted rule. A separate clause must support
    // another rule independently, with a stronger action match.
    inputs
        .raw
        .iter()
        .copied()
        .zip(pools)
        .skip(inputs.sentence_count)
        .filter(|(text, pool)| !pool.covered && usable(text))
        .filter_map(|(text, mut pool)| {
            pool.candidates
                .retain(|c| scores[c.index] < MIN_COSINE && !c.weak && c.strength >= 0.55);
            let best = pool
                .candidates
                .iter()
                .map(|c| c.strength)
                .max_by(f32::total_cmp)?;
            Some((best, text, pool))
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, text, pool)| (text, pool))
}

impl Pool {
    pub(super) fn consider(
        &mut self,
        index: usize,
        [trigger, combined, summary]: [f32; 3],
        hit: bool,
    ) {
        self.covered |= hit;
        if !hit && trigger >= 0.35 && combined.min(summary) >= 0.45 {
            // A strong combined match can stand on its own. For weaker
            // matches require evidence beyond the title. Gate the request,
            // not individual rivals in the ambiguity check.
            let agreement = combined.min(summary);
            self.actionable |= combined >= 0.55
                || (agreement >= 0.50 && agreement > trigger)
                || summary >= trigger + 0.10;
            self.candidates.push(Candidate {
                index,
                strength: (combined + summary) * 0.5,
                weak: combined < 0.50,
            });
        }
    }

    pub(super) fn confirm(
        self,
        rules: &[&Rule],
        task: &str,
        port: u16,
        start: Instant,
    ) -> anyhow::Result<Option<usize>> {
        self.select(rules, start, |docs, timeout| {
            LlamaRerank::new(client_with_timeout(timeout), port).rerank(task, docs)
        })
    }

    fn select(
        mut self,
        rules: &[&Rule],
        start: Instant,
        infer: impl FnOnce(&[String], Duration) -> anyhow::Result<Vec<f32>>,
    ) -> anyhow::Result<Option<usize>> {
        self.candidates
            .sort_by(|a, b| b.strength.total_cmp(&a.strength));
        self.candidates.truncate(MAX_CANDIDATES);
        if self.candidates.is_empty() {
            return Ok(None);
        }
        // Compare the full approved statement with a topic-only control.
        // Six documents at most, so LlamaRerank sends a single batch.
        let mut docs = Vec::with_capacity(self.candidates.len() * 2);
        for candidate in &self.candidates {
            let rule = rules[candidate.index];
            docs.push(rule.condition.clone());
            docs.push(format!("{}\n{}", rule.condition, rule.content));
        }
        let budget = MAX_WAIT.min(vectors::BUDGET.saturating_sub(start.elapsed()));
        anyhow::ensure!(!budget.is_zero(), "rerank deadline");
        let sent = Instant::now();
        let scores = infer(&docs, budget)?;
        anyhow::ensure!(
            scores.len() == docs.len()
                && scores.iter().all(|s| s.is_finite())
                && sent.elapsed() <= budget
                && start.elapsed() <= vectors::BUDGET,
            "invalid or late shared rerank"
        );
        let mut confirmed = Vec::new();
        let (pairs, _) = scores.as_chunks::<2>();
        for (candidate, &[topic, full]) in self.candidates.iter().zip(pairs) {
            // Raw bge-reranker-v2-m3 logits, not cosine scores. A weaker
            // statement needs a larger improvement over its title alone.
            let gain = full - topic;
            let accept = if candidate.weak {
                full >= 0.0 && gain >= 6.0
            } else {
                (full >= -2.0 && gain >= 3.0) || (full >= -3.5 && gain >= 6.0)
            };
            if accept {
                confirmed.push((candidate.index, full));
            }
        }
        confirmed.sort_by(|a, b| b.1.total_cmp(&a.1));
        let Some(&(index, best)) = confirmed.first() else {
            return Ok(None);
        };
        if confirmed.get(1).is_some_and(|other| best - other.1 < 1.) {
            return Ok(None);
        }
        Ok(Some(index))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(i: i64) -> Rule {
        Rule {
            id: i,
            condition: format!("topic {i}"),
            content: format!("summary {i}"),
            reference: "private".into(),
            topic: "local".into(),
            semantic: true,
            group: false,
        }
    }

    #[test]
    fn only_three_strongest_pairs_share_a_single_call() {
        let rules: Vec<_> = (0..5).map(rule).collect();
        let mut pool = Pool::default();
        for (i, score) in [0.51, 0.58, 0.56, 0.54, 0.53].into_iter().enumerate() {
            pool.consider(i, [0.5, score, score], false);
        }
        let result = pool.select(
            &rules.iter().collect::<Vec<_>>(),
            Instant::now(),
            |docs, timeout| {
                assert!(timeout <= MAX_WAIT);
                assert_eq!(
                    docs,
                    [
                        "topic 1",
                        "topic 1\nsummary 1",
                        "topic 2",
                        "topic 2\nsummary 2",
                        "topic 3",
                        "topic 3\nsummary 3"
                    ]
                );
                Ok(vec![-1., 1., -10., -3., -10., -5.])
            },
        );
        assert_eq!(result.unwrap(), Some(2));
    }

    #[test]
    fn weak_evidence_ambiguous_results_and_invalid_responses_cannot_promote() {
        let a = rule(1);
        let b = rule(2);
        let rules = [&a, &b];
        let two = || {
            let mut pool = Pool::default();
            pool.consider(0, [0.4, 0.46, 0.5], false);
            pool.consider(1, [0.5, 0.56, 0.5], false);
            pool
        };
        for scores in [
            // Candidate 1 ranks first. The second pair belongs to weak candidate 0.
            vec![-1., 1., -9., -1.],
            vec![-9., 1., -9., 0.75],
            vec![0., 1., 0., 1.],
        ] {
            assert_eq!(
                two()
                    .select(&rules, Instant::now(), |_, _| Ok(scores))
                    .unwrap(),
                None
            );
        }
        assert_eq!(
            two()
                .select(&rules, Instant::now(), |_, _| Ok(vec![-9., -2., -9., 1.]))
                .unwrap(),
            Some(0)
        );
        for scores in [vec![-9., 1.], vec![-9., 1., f32::NAN, 1.]] {
            assert!(
                two()
                    .select(&rules, Instant::now(), |_, _| Ok(scores))
                    .is_err()
            );
        }
        assert!(
            two()
                .select(&rules, Instant::now(), |_, _| anyhow::bail!("offline"))
                .is_err()
        );
        assert!(
            two()
                .select(&rules, Instant::now() - vectors::BUDGET, |_, _| panic!())
                .is_err()
        );
        let mut miss = Pool::default();
        miss.consider(0, [0.7, 0.4, 0.1], false);
        miss.consider(1, [0.1, 0.7, 0.7], false);
        assert_eq!(
            miss.select(&rules, Instant::now(), |_, _| panic!())
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_weak_topic_alone_does_not_trigger_rerank_but_still_competes() {
        let task = "what should we do";
        let inputs = Inputs::new(task, true);
        let pick_miss = |signals: Option<[f32; 3]>| {
            let mut pool = Pool::default();
            pool.consider(0, [0.61, 0.52, 0.48], false);
            if let Some(signals) = signals {
                pool.consider(1, signals, false);
            }
            pick(task, &inputs, vec![pool], &[0., 0.])
        };
        assert!(pick_miss(None).is_none());
        assert!(pick_miss(Some([0.49, 0.51, 0.46])).is_none());
        for signals in [[0.60, 0.59, 0.51], [0.46, 0.51, 0.52], [0.36, 0.47, 0.49]] {
            let (_, pool) = pick_miss(Some(signals)).unwrap();
            assert_eq!(pool.candidates.len(), 2);
        }
    }

    #[test]
    fn use_the_complete_question_and_only_revisit_an_uncovered_clause() {
        let task = "如何检查发布结果？请只列出约定。";
        let inputs = Inputs::new(task, true);
        let pools = inputs
            .raw
            .iter()
            .map(|_| {
                let mut pool = Pool::default();
                pool.consider(0, [0.4, 0.56, 0.51], false);
                pool
            })
            .collect();
        assert_eq!(
            pick(task, &inputs, pools, &[0.]).unwrap().0,
            "如何检查发布结果？"
        );

        let task = "检查日志和审查代码";
        let inputs = Inputs::new(task, true);
        let mut pools = Vec::new();
        for &text in &inputs.raw {
            let mut pool = Pool::default();
            pool.consider(0, [0.6; 3], text == "检查日志");
            pool.consider(1, [0.56; 3], false);
            pools.push(pool);
        }
        let (text, pool) = pick(task, &inputs, pools, &[0.75, 0.]).unwrap();
        assert_eq!(text, "审查代码");
        assert_eq!(pool.candidates.len(), 1);
        assert_eq!(pool.candidates[0].index, 1);

        let task = "不要检查日志";
        let inputs = Inputs::new(task, true);
        let pools = inputs.raw.iter().map(|_| Pool::default()).collect();
        assert!(pick(task, &inputs, pools, &[0.]).is_none());
    }
}
