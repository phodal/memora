//! One bounded cross-encoder pass for near misses. Only the
//! task text and already eligible, opted-in grant text go to loopback.
mod review;
use super::{
    Rule,
    matching::MIN_COSINE,
    queries::{Inputs, Script, excluded, script},
    vectors,
};
use memora_model::{LlamaRerank, Rerank, client_with_timeout};
use review::Review;
use std::time::{Duration, Instant};

const MAX_CANDIDATES: usize = 3;
pub(super) const MAX_WAIT: Duration = Duration::from_millis(150);

struct Candidate {
    index: usize,
    strength: f32,
    weak: bool,
    action: bool,
}

impl Candidate {
    fn recoverable(&self, scores: &[f32]) -> bool {
        scores[self.index] < MIN_COSINE && !self.weak && self.strength >= 0.55
    }
}

#[derive(Default)]
pub(super) struct Pool {
    pub(super) covered: bool,
    actionable: bool,
    candidates: Vec<Candidate>,
}

pub(super) enum Pass<'a> {
    Review(Review),
    Recover(&'a str, Pool),
}

pub(super) fn plan<'a>(
    task: &'a str,
    inputs: &Inputs<'a>,
    pools: Vec<Pool>,
    primary: &[[f32; 3]],
    rules: &[&Rule],
    scores: &[f32],
) -> Option<Pass<'a>> {
    let recovery = pick(task, inputs, pools, scores).map(|(q, p)| Pass::Recover(q, p));
    // An uncovered clause takes priority over rechecking the one known hit.
    // Only explicit retrospective questions may preempt an existing recovery.
    if recovery.is_some()
        && (scores.iter().any(|s| *s >= MIN_COSINE) || !review::retrospective(task.trim()))
    {
        return recovery;
    }
    Review::for_rules(task, primary, scores, rules)
        .map(Pass::Review)
        .or(recovery)
}

// Compare only documents and query text from the same embedding input.
// A client sometimes appends output instructions after the question mark.
fn pick<'a>(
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
            pool.candidates.retain(|c| c.recoverable(scores));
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
    pub(super) fn needs_recovery(&self, scores: &[f32]) -> bool {
        !self.covered
            && scores.iter().any(|s| *s >= MIN_COSINE)
            && self.candidates.iter().any(|c| c.recoverable(scores))
    }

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
                action: summary >= 0.55 && summary - trigger >= 0.15,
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
        mut infer: impl FnMut(&[String], Duration) -> anyhow::Result<Vec<f32>>,
    ) -> anyhow::Result<Option<usize>> {
        self.candidates
            .sort_by(|a, b| b.strength.total_cmp(&a.strength));
        self.candidates.truncate(MAX_CANDIDATES);
        if self.candidates.is_empty() {
            return Ok(None);
        }
        // A title score can only affect the gain test. Check the absolute
        // floor first and skip titles that cannot change the decision.
        // Both batches together must fit the original reranking deadline.
        let sent = Instant::now();
        let mut batch = |docs: &[String]| -> anyhow::Result<Vec<f32>> {
            let budget = MAX_WAIT
                .saturating_sub(sent.elapsed())
                .min(vectors::BUDGET.saturating_sub(start.elapsed()));
            anyhow::ensure!(!budget.is_zero(), "rerank deadline");
            let scores = infer(docs, budget)?;
            anyhow::ensure!(
                scores.len() == docs.len()
                    && scores.iter().all(|s| s.is_finite())
                    && sent.elapsed() <= MAX_WAIT
                    && start.elapsed() <= vectors::BUDGET,
                "invalid or late shared rerank"
            );
            Ok(scores)
        };
        let statements: Vec<_> = self
            .candidates
            .iter()
            .map(|candidate| {
                let rule = rules[candidate.index];
                format!("{}\n{}", rule.condition, rule.content)
            })
            .collect();
        let scores = batch(&statements)?;
        let viable: Vec<_> = self
            .candidates
            .iter()
            .zip(scores)
            .filter(|(candidate, full)| {
                *full
                    >= if candidate.weak && !candidate.action {
                        0.0
                    } else {
                        -3.5
                    }
            })
            .collect();
        if viable.is_empty() {
            return Ok(None);
        }
        let topics: Vec<_> = viable
            .iter()
            .map(|(candidate, _)| rules[candidate.index].condition.clone())
            .collect();
        let mut confirmed = Vec::new();
        for ((candidate, full), topic) in viable.into_iter().zip(batch(&topics)?) {
            // Raw BGE logits. Weaker candidates or marginal statements
            // must improve by six points over the title alone.
            let required = if candidate.weak || full < -2.0 {
                6.0
            } else {
                3.0
            };
            if full - topic >= required {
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

    pub(super) fn rule(i: i64) -> Rule {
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
    fn an_implicit_cross_language_question_preserves_actionable_recovery() {
        let task = "In the previous project, which approvals did we need?";
        let inputs = Inputs::new(task, true);
        let mut grant = rule(1);
        grant.content = "送交前需要两名同事批准".into();
        let signals = [[0.53, 0.56, 0.51]];
        let choose = |actionable| {
            let mut pools: Vec<_> = inputs.raw.iter().map(|_| Pool::default()).collect();
            if actionable {
                pools[0].consider(0, signals[0], false);
            }
            plan(task, &inputs, pools, &signals, &[&grant], &[0.])
        };
        assert!(matches!(choose(true), Some(Pass::Recover(_, _))));
        assert!(matches!(
            choose(false),
            Some(Pass::Review(Review::Question(_, false)))
        ));
    }

    #[test]
    fn a_weak_hit_cannot_consume_the_pass_for_an_uncovered_action() {
        let task = "Run the checks and review the docs";
        let inputs = Inputs::new(task, true);
        let mut pools: Vec<_> = inputs.raw.iter().map(|_| Pool::default()).collect();
        let last = pools.last_mut().unwrap();
        last.consider(1, [0.50, 0.59, 0.57], false);
        let signals = [[0.55; 3]; 2];
        let scores = [0.63, 0.0];
        assert!(matches!(
            Review::plan(task, &signals, &scores),
            Some(Review::CheckHit(0))
        ));
        assert!(matches!(
            plan(task, &inputs, pools, &signals, &[], &scores),
            Some(Pass::Recover("review the docs", _))
        ));
    }

    #[test]
    fn only_three_statements_and_viable_titles_share_the_deadline() {
        let rules: Vec<_> = (0..5).map(rule).collect();
        let mut pool = Pool::default();
        for (i, score) in [0.51, 0.58, 0.56, 0.54, 0.53].into_iter().enumerate() {
            pool.consider(i, [0.5, score, score], false);
        }
        let mut calls = 0;
        let mut previous = MAX_WAIT;
        let result = pool.select(
            &rules.iter().collect::<Vec<_>>(),
            Instant::now(),
            |docs, timeout| {
                assert!(timeout <= previous);
                previous = timeout;
                calls += 1;
                if calls == 1 {
                    assert_eq!(
                        docs,
                        [
                            "topic 1\nsummary 1",
                            "topic 2\nsummary 2",
                            "topic 3\nsummary 3"
                        ]
                    );
                    Ok(vec![1., -5., -3.])
                } else {
                    assert_eq!(docs, ["topic 1", "topic 3"]);
                    Ok(vec![-1., -10.])
                }
            },
        );
        assert_eq!(calls, 2);
        assert_eq!(result.unwrap(), Some(3));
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
        let check = |full: Vec<f32>, titles: Vec<f32>| {
            let mut replies = [full, titles].into_iter();
            two().select(&rules, Instant::now(), |_, _| Ok(replies.next().unwrap()))
        };
        // Strong candidate first, weak second. Preserve the old logit
        // boundaries, ambiguity guard and failure semantics.
        assert_eq!(check(vec![-4., -0.1], vec![]).unwrap(), None);
        assert_eq!(check(vec![1., -1.], vec![-1.]).unwrap(), None);
        assert_eq!(check(vec![1., 0.75], vec![-9., -9.]).unwrap(), None);
        assert_eq!(check(vec![-2., 1.], vec![-5., -5.]).unwrap(), Some(0));
        assert_eq!(check(vec![-3.5, -0.1], vec![-9.5]).unwrap(), Some(1));
        assert_eq!(check(vec![-4., 0.], vec![-6.]).unwrap(), Some(0));
        for bad in [vec![1.], vec![1., f32::NAN]] {
            assert!(check(bad.clone(), vec![]).is_err());
            assert!(check(vec![1., 1.], bad).is_err());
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
    fn action_evidence_still_requires_the_stronger_logit_gap() {
        let r = rule(1);
        for (summary, topic, hit) in [(0.59, -9.0, true), (0.59, -7.0, false), (0.51, -9.0, false)]
        {
            let mut pool = Pool::default();
            pool.consider(0, [0.38, 0.48, summary], false);
            let result = pool
                .select(&[&r], Instant::now(), |docs, _| {
                    Ok(vec![if docs[0].contains('\n') { -2.0 } else { topic }])
                })
                .unwrap();
            assert_eq!(result.is_some(), hit);
        }
    }

    #[test]
    fn no_topic_call_below_both_floors_and_no_partial_decision_on_error() {
        let strong = rule(1);
        let weak = rule(2);
        let rules = [&strong, &weak];
        let pool = || {
            let mut pool = Pool::default();
            pool.consider(0, [0.5, 0.56, 0.5], false);
            pool.consider(1, [0.4, 0.48, 0.5], false);
            pool
        };
        let mut calls = 0;
        let result = pool().select(&rules, Instant::now(), |_, _| {
            calls += 1;
            Ok(vec![-3.51, -0.01])
        });
        assert_eq!(result.unwrap(), None);
        assert_eq!(calls, 1);
        let failed = pool().select(&rules, Instant::now(), |docs, _| {
            if docs.len() == 2 {
                Ok(vec![1., -1.])
            } else {
                assert_eq!(docs, ["topic 1"]);
                anyhow::bail!("lost connection during second batch")
            }
        });
        assert!(failed.is_err());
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
