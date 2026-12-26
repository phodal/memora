//! Reconcile whole-request relevance with the first pass. No rule identities
//! or project vocabulary are used to decide whether a match is plausible.
use super::*;
use crate::shared::{matching::across_languages, queries::asks_separately};

pub(in crate::shared) enum Review {
    Question(Vec<usize>, bool),
    CheckHit(usize),
    CheckAnswer(usize),
}

pub(super) fn retrospective(task: &str) -> bool {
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
                        | "did"
                        | "will"
                        | "would"
                        | "could"
                        | "may"
                        | "might"
                        | "are"
                        | "am"
                        | "was"
                        | "were"
                        | "has"
                        | "have"
                        | "had"
                )
        }
        Script::Other => false,
    }
}

impl Review {
    #[cfg(test)]
    pub(super) fn plan(task: &str, signals: &[[f32; 3]], scores: &[f32]) -> Option<Self> {
        Self::for_rules(task, signals, scores, &[])
    }

    pub(super) fn for_rules(
        task: &str,
        signals: &[[f32; 3]],
        scores: &[f32],
        rules: &[&Rule],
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
        // Different languages need not share a formula for recalling a past
        // decision. Require agreement across all three views before opening
        // this path for a question without a retrospective cue.
        let prior = retrospective(task);
        let aligned = |i: usize| {
            task.ends_with(['?', '？'])
                && focus_clause(task).is_some()
                && signals[i].iter().all(|&s| s >= 0.50)
                && rules
                    .get(i)
                    .is_some_and(|r| across_languages(task, &r.content))
        };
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
            if prior
                && title.min(full).min(summary) < 0.65
                && !task
                    .split(['，', ','])
                    .any(super::super::actions::completed)
            {
                return Some(Self::CheckAnswer(i));
            }
            return None;
        }
        if !prior && !task.ends_with(['?', '？']) {
            return None;
        }
        // The answer can be much closer than its short trigger. Require
        // independent support from both the full record and its summary.
        let mut candidates: Vec<_> = signals
            .iter()
            .enumerate()
            .filter_map(|(i, &[title, full, summary])| {
                ((prior || aligned(i))
                    && full.min(summary) >= 0.40
                    && full.max(summary) >= 0.45
                    && (title >= 0.35 || summary >= MIN_COSINE))
                    .then_some((i, full + summary))
            })
            .collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        let truncated = candidates.len() > MAX_CANDIDATES;
        candidates.truncate(MAX_CANDIDATES);
        (!candidates.is_empty())
            .then(|| Self::Question(candidates.into_iter().map(|(i, _)| i).collect(), truncated))
    }

    // A tie between plausible answers is unresolved. Two clearly
    // irrelevant answers, however, can still establish a negative.
    fn conclusive(&self, logits: &[f32], ambiguous: bool) -> bool {
        !matches!(self, Self::Question(_, true)) && (!ambiguous || logits.iter().all(|&v| v < -0.5))
    }

    pub(in crate::shared) fn check(
        self,
        task: &str,
        rules: &[&Rule],
        port: u16,
        start: Instant,
        scores: &mut [f32],
    ) -> anyhow::Result<bool> {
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
            Self::Question(ids, _) => ids.iter().copied().flat_map(views).collect(),
            Self::CheckAnswer(i) => views(*i).into(),
            Self::CheckHit(i) => vec![format!("{}\n{}", rules[*i].condition, rules[*i].content)],
        };
        let sent = Instant::now();
        let budget = MAX_WAIT.min(vectors::BUDGET.saturating_sub(start.elapsed()));
        let batch = |query: &str, docs: &[String]| {
            let left = budget.saturating_sub(sent.elapsed());
            anyhow::ensure!(!left.is_zero(), "rerank deadline");
            let logits = LlamaRerank::new(client_with_timeout(left), port).rerank(query, docs)?;
            anyhow::ensure!(sent.elapsed() <= budget, "late relevance check");
            Ok(logits)
        };
        let logits = batch(task, &docs)?;
        let decision = self.answer(&logits);
        let complete = self.conclusive(&logits, decision.is_none());
        let Some(answer) = decision else {
            return Ok(complete);
        };
        let rule = rules[answer.index];
        let follow = answer.follow_up(task, &rule.content);
        let accepted = match follow {
            Some(Probe::Contrast) => {
                // Remove the retrospective template. A borderline answer must
                // add evidence beyond the topic on the unmodified question.
                let raw = [
                    format!("{}\n{}", rule.condition, rule.content),
                    rule.condition.clone(),
                ];
                let evidence = batch(task, &raw)?;
                Probe::supports_answer(evidence[0], evidence[1])
            }
            Some(Probe::Focus(question)) => {
                // Context can dominate the object being asked about. A
                // fragment may veto a marginal answer but never create one.
                let focus = batch(question, &views(answer.index))?;
                Probe::supports_focus(focus[0], focus[1])
            }
            None => answer.accepted,
        };
        answer.commit(accepted, scores);
        Ok(complete)
    }

    #[cfg(test)]
    fn apply(self, logits: &[f32], scores: &mut [f32]) {
        if let Some(answer) = self.answer(logits) {
            answer.commit(answer.accepted, scores);
        }
    }

    fn answer(&self, logits: &[f32]) -> Option<Answer> {
        match self {
            Self::CheckHit(index) => Some(Answer {
                index: *index,
                accepted: logits[0] >= -2.,
                confidence: None,
            }),
            Self::CheckAnswer(index) => Some(Answer {
                index: *index,
                accepted: logits[0].max(logits[1]) >= 0.,
                confidence: Some(((logits[0] + logits[1]) * 0.5, logits[0].min(logits[1]))),
            }),
            Self::Question(ids, _) => {
                // Require positive average evidence and a lead over the
                // nearest rival. Never turn a tie into multiple deliveries.
                let mut ranked: Vec<_> = ids
                    .iter()
                    .copied()
                    .zip(logits.as_chunks::<2>().0)
                    .map(|(i, p)| (i, (p[0] + p[1]) * 0.5, p[0].min(p[1])))
                    .collect();
                ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
                let (i, mean, weakest) = ranked[0];
                if ranked.get(1).is_some_and(|(_, next, _)| mean - next < 1.) {
                    return None;
                }
                Some(Answer {
                    index: i,
                    accepted: mean >= 0.25 && weakest >= -0.5,
                    confidence: Some((mean, weakest)),
                })
            }
        }
    }
}

struct Answer {
    index: usize,
    accepted: bool,
    // Mean and lower logit of the two answer views, not probabilities.
    confidence: Option<(f32, f32)>,
}

enum Probe<'a> {
    Contrast,
    Focus(&'a str),
}

impl Probe<'_> {
    fn supports_answer(statement: f32, topic: f32) -> bool {
        statement >= -3.5 && statement - topic >= 3.
    }

    fn supports_focus(full: f32, summary: f32) -> bool {
        full.max(summary) >= -3.5
    }
}

impl Answer {
    fn commit(&self, accepted: bool, scores: &mut [f32]) {
        scores[self.index] = if accepted {
            scores[self.index].max(MIN_COSINE)
        } else {
            0.
        };
    }

    fn follow_up<'a>(&self, task: &'a str, summary: &str) -> Option<Probe<'a>> {
        let (mean, weakest) = self.confidence?;
        if !across_languages(task, summary) {
            return None;
        }
        if !self.accepted {
            return (mean >= -0.5 && weakest >= -1.).then_some(Probe::Contrast);
        }
        if mean >= 2.5 && weakest >= 0. {
            return None;
        }
        focus_clause(task).map(Probe::Focus)
    }
}

// Keep ordinary single-clause questions on the existing recovery path.
fn focus_clause(task: &str) -> Option<&str> {
    let (context, focus) = task.rsplit_once([',', '，'])?;
    let focus = focus.trim();
    (script(context) == script(task) && script(focus) == script(task) && !excluded(focus))
        .then_some(focus)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_and_competing_answers_do_not_certify_a_miss() {
        let tied = Review::Question(vec![0, 1], false);
        for (logits, complete) in [([1.0, 1.0, 1.1, 1.2], false), ([-3., -3., -3., -3.2], true)] {
            let decision = tied.answer(&logits);
            assert!(decision.is_none());
            assert_eq!(tied.conclusive(&logits, decision.is_none()), complete);
        }
        let capped = Review::Question(vec![0, 1, 2], true);
        assert!(!capped.conclusive(&[-7.; 6], true));
        assert!(!capped.conclusive(&[-4., -4., -6., -6., -8., -8.], false));
        assert!(!statement("Would we retain the previous forms"));
    }

    #[test]
    fn implicit_questions_need_cross_language_agreement_on_all_views() {
        let task = "Under the earlier policy, how should the minutes be signed?";
        let mut rule = super::super::tests::rule(1);
        rule.content = "签字必须使用蓝色墨水".into();
        let plan = |q, terms, rule| Review::for_rules(q, &[terms], &[0.], &[rule]);
        assert!(matches!(
            plan(task, [0.54; 3], &rule),
            Some(Review::Question(_, false))
        ));
        assert!(plan(task, [0.56, 0.52, 0.31], &rule).is_none());
        assert!(plan("How should we sign without ink?", [0.55; 3], &rule).is_none());
        let mut rule = super::super::tests::rule(2);
        rule.content = "Sign all minutes in blue ink".into();
        assert!(plan(task, [0.54; 3], &rule).is_none());
        assert!(plan("在以前的项目中，会议纪要要怎么签署？", [0.54; 3], &rule).is_some());
    }

    #[test]
    fn only_borderline_evidence_earns_one_more_comparison() {
        let q = "At the previous meeting, how did we agree to sign the minutes?";
        let summary = "会议纪要必须使用蓝色墨水签字";
        let pick = |logits: &[f32]| Review::Question(vec![0], false).answer(logits).unwrap();
        let weak = pick(&[0.5, -0.3]);
        assert!(!weak.accepted);
        assert!(matches!(weak.follow_up(q, summary), Some(Probe::Contrast)));
        assert!(!Probe::supports_answer(-1., -2.));
        assert!(!Probe::supports_answer(-4., -9.));
        assert!(Probe::supports_answer(-2., -6.));
        assert!(weak.follow_up(q, "Sign minutes in ink").is_none());
        assert!(pick(&[-3., -3.]).follow_up(q, summary).is_none());
        assert!(pick(&[3., 4.]).follow_up(q, summary).is_none());
        assert!(
            Review::Question(vec![0, 1], false)
                .answer(&[0., 0., -0.1, -0.1])
                .is_none()
        );
        let hit = pick(&[1., 1.]);
        assert!(hit.accepted);
        assert!(matches!(
            hit.follow_up(q, summary),
            Some(Probe::Focus("how did we agree to sign the minutes?"))
        ));
        assert!(!Probe::supports_focus(-5., -4.));
        assert!(Probe::supports_focus(-6., 0.));
        assert!(
            hit.follow_up("How had we agreed to sign the minutes?", summary)
                .is_none()
        );
    }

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
        let Some(Review::Question(ids, true)) = plan("上次约定的清点步骤是什么？")
        else {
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
