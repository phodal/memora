//! Reconcile whole-request relevance with the first pass. No rule identities
//! or project vocabulary are used to decide whether a match is plausible.
use super::*;
use crate::shared::queries::asks_separately;

pub(in crate::shared) enum Review {
    Question(Vec<usize>),
    CheckHit(usize),
    CheckAnswer(usize),
}

fn retrospective(task: &str) -> bool {
    task.ends_with(['?', '？'])
        && (task
            .to_ascii_lowercase()
            .split(|c: char| !c.is_ascii_alphabetic())
            .any(|w| {
                matches!(
                    w,
                    "agreed" | "agree" | "convention" | "conventions" | "recorded" | "previously"
                )
            })
            || ["约定", "记录过", "惯例", "约好", "上次", "以往", "沿用"]
                .iter()
                .any(|s| task.contains(s)))
}

// Users often omit the final question mark. Restrict the veto to
// statements with enough context to compare the requested object.
fn statement(task: &str) -> bool {
    let body = task.trim_end_matches(['.', '。']);
    if body.ends_with(['?', '？']) {
        return false;
    }
    match script(body) {
        Script::Han => {
            body.chars().count() >= 12
                && !body.ends_with(['吗', '呢'])
                && !["什么", "如何", "怎样", "怎么", "哪些", "是否", "哪里", "谁"]
                    .iter()
                    .any(|q| body.contains(q))
        }
        Script::Latin => {
            body.split_whitespace().count() >= 5
                && !matches!(
                    body.split_whitespace()
                        .next()
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .as_str(),
                    "what"
                        | "how"
                        | "when"
                        | "which"
                        | "where"
                        | "who"
                        | "why"
                        | "do"
                        | "does"
                        | "can"
                        | "is"
                        | "should"
                )
        }
        Script::Other => false,
    }
}

impl Review {
    pub(in crate::shared) fn plan(
        task: &str,
        signals: &[[f32; 3]],
        scores: &[f32],
    ) -> Option<Self> {
        let task = task.trim();
        let body = task.strip_suffix(['?', '？', '.', '。']).unwrap_or(task);
        if script(task) == Script::Other
            || excluded(task)
            || asks_separately(task)
            || body.contains(['?', '？', '。', '!', '！', ';', '；', '\n'])
        {
            return None;
        }
        let mut hits = scores.iter().enumerate().filter(|(_, s)| **s >= MIN_COSINE);
        if let Some((i, &score)) = hits.next() {
            // Declarative tasks can resemble a rule through a shared action
            // alone, especially when splitting off the object made it a hit.
            if hits.next().is_some() {
                return None;
            }
            let [title, full, summary] = signals[i];
            if score < 0.70 && title < 0.65 && statement(task) {
                return Some(Self::CheckHit(i));
            }
            // A clause may match a shared setting, while the question asks
            // about a different step. Keep clear three-way matches.
            if retrospective(task)
                && title.min(full).min(summary) < 0.65
                && !task
                    .split(['，', ','])
                    .any(super::super::actions::completed)
            {
                return Some(Self::CheckAnswer(i));
            }
            return None;
        }
        if !retrospective(task) {
            return None;
        }
        // The answer can be much closer than its short trigger. Require
        // independent support from both the full record and its summary.
        let mut candidates: Vec<_> = signals
            .iter()
            .enumerate()
            .filter_map(|(i, &[title, full, summary])| {
                (full.min(summary) >= 0.40
                    && full.max(summary) >= 0.45
                    && (title >= 0.35 || summary >= MIN_COSINE))
                    .then_some((i, full + summary))
            })
            .collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        candidates.truncate(MAX_CANDIDATES);
        (!candidates.is_empty())
            .then(|| Self::Question(candidates.into_iter().map(|(i, _)| i).collect()))
    }

    pub(in crate::shared) fn check(
        self,
        task: &str,
        rules: &[&Rule],
        port: u16,
        start: Instant,
        scores: &mut [f32],
    ) -> anyhow::Result<()> {
        // Score the same approved answer with and without the short
        // topic. Matching the topic alone cannot justify a new result.
        let views = |i: usize| {
            let r = rules[i];
            if script(task) == Script::Han {
                [
                    format!("之前约定的做法（{}）：{}", r.condition, r.content),
                    format!("之前约定的做法：{}", r.content),
                ]
            } else {
                [
                    format!("Our agreed practice for {} is: {}", r.condition, r.content),
                    format!("Our agreed practice is: {}", r.content),
                ]
            }
        };
        let docs: Vec<_> = match &self {
            Self::Question(ids) => ids.iter().copied().flat_map(views).collect(),
            Self::CheckAnswer(i) => views(*i).into(),
            Self::CheckHit(i) => vec![format!("{}\n{}", rules[*i].condition, rules[*i].content)],
        };
        let sent = Instant::now();
        let budget = MAX_WAIT.min(vectors::BUDGET.saturating_sub(start.elapsed()));
        anyhow::ensure!(!budget.is_zero(), "rerank deadline");
        let logits = LlamaRerank::new(client_with_timeout(budget), port).rerank(task, &docs)?;
        anyhow::ensure!(sent.elapsed() <= budget, "late relevance check");
        self.apply(&logits, scores);
        Ok(())
    }

    fn apply(self, logits: &[f32], scores: &mut [f32]) {
        match self {
            Self::CheckHit(i) => {
                if logits[0] < -2.0 {
                    scores[i] = 0.;
                }
            }
            Self::CheckAnswer(i) => {
                if logits[0] < 0.0 && logits[1] < 0.0 {
                    scores[i] = 0.;
                }
            }
            Self::Question(ids) => {
                // Require positive average evidence and a lead over the
                // nearest rival. Never turn a tie into multiple deliveries.
                let mut ranked: Vec<_> = ids
                    .into_iter()
                    .zip(logits.as_chunks::<2>().0)
                    .map(|(i, p)| (i, (p[0] + p[1]) * 0.5, p[0].min(p[1])))
                    .collect();
                ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
                let (i, mean, weakest) = ranked[0];
                if mean >= 0.25
                    && weakest >= -0.5
                    && ranked.get(1).is_none_or(|(_, next, _)| mean - next >= 1.0)
                {
                    scores[i] = MIN_COSINE;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_can_recover_a_weak_title_but_not_a_near_tie() {
        let task = "What had we agreed for archiving the results?";
        let signals = [[0.3, 0.53, 0.68], [0.5, 0.55, 0.54]];
        let mut scores = [0., 0.];
        let plan = || Review::plan(task, &signals, &[0., 0.]).unwrap();
        plan().apply(&[3., -2., -3., -3.], &mut scores);
        assert_eq!(scores, [0., 0.]);
        plan().apply(&[2., 2., 1.8, 1.7], &mut scores);
        assert_eq!(scores, [0., 0.]);
        plan().apply(&[1.5, 2., -1., -1.], &mut scores);
        assert_eq!(scores, [MIN_COSINE, 0.]);
    }

    #[test]
    fn bounded_whole_question_review_preserves_exclusions_and_independent_requests() {
        let candidates = [[0.5, 0.51, 0.52]; 10];
        let plan = |q| Review::plan(q, &candidates, &[0.; 10]);
        let Some(Review::Question(ids)) = plan("上次约定的清点步骤是什么？") else {
            panic!()
        };
        assert_eq!(ids.len(), MAX_CANDIDATES);
        for q in [
            "上次约定的清点和入库分别是什么？",
            "上次约定的清点步骤是什么？如何登记？",
            "What was agreed except for the last step?",
            "How long does an inventory take?",
        ] {
            assert!(plan(q).is_none());
        }
        assert!(
            Review::plan(
                "What was agreed for shipping?",
                &[[0.99, 0.31, 0.12]],
                &[0.]
            )
            .is_none()
        );
    }

    #[test]
    fn reject_a_single_tangential_hit_without_discarding_other_actions() {
        let signals = [[0.55, 0.56, 0.55]; 2];
        let mut scores = [0., 0.63];
        let task = "Put the letters on a different shelf";
        for q in [task, &format!("{task}.")] {
            assert!(matches!(
                Review::plan(q, &signals, &scores),
                Some(Review::CheckHit(1))
            ));
        }
        assert!(Review::plan("装订成册时怎样选择适用的厚度", &signals, &scores).is_none());
        assert!(Review::plan(task, &signals, &[0.63, 0.63]).is_none());
        assert!(Review::plan(task, &signals, &[0., 0.8]).is_none());
        Review::plan(task, &signals, &scores)
            .unwrap()
            .apply(&[-6.], &mut scores);
        assert_eq!(scores, [0., 0.]);
    }

    #[test]
    fn a_weak_question_hit_requires_two_negative_views_for_a_veto() {
        let mut scores = [0.65];
        let plan = || {
            Review::plan(
                "What was agreed for parcel deliveries?",
                &[[0.5, 0.6, 0.65]],
                &[0.65],
            )
            .unwrap()
        };
        plan().apply(&[-3., 1.], &mut scores);
        assert_eq!(scores, [0.65]);
        plan().apply(&[-3., -1.], &mut scores);
        assert_eq!(scores, [0.]);
    }
}
