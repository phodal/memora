//! Additional evidence for English queries against approved Chinese rules.
//! Classify each input once, outside the candidate loop.
use super::queries::{Script, script};

#[derive(Default, Clone, Copy)]
pub(super) struct Intent {
    past: bool,
    sufficiency: bool,
    prevention: bool,
}

impl Intent {
    pub fn classify(task: &str, text: &str) -> Self {
        if script(text) != Script::Latin {
            return Self::default();
        }
        let lower = text.to_ascii_lowercase();
        let mut words = lower.split_whitespace();
        Self {
            past: past_action(text) && event_request(task),
            sufficiency: task == text
                && [
                    " enough ",
                    " suffice ",
                    " sufficient ",
                    " adequate ",
                    " rely on ",
                ]
                .iter()
                .any(|s| lower.contains(s))
                && [" before ", " for ", " during ", " when "]
                    .iter()
                    .any(|s| lower.contains(s)),
            prevention: words.any(|w| {
                matches!(w, "prevent" | "avoid")
                    || (matches!(w, "keep" | "stop") && lower.contains(" from "))
            }),
        }
    }

    pub fn supports(
        self,
        [trigger, combined, action]: [f32; 3],
        summary: &str,
        event: impl FnOnce() -> Option<[f32; 2]>,
    ) -> bool {
        if trigger < 0.35 || combined < 0.45 || action < 0.50 {
            return false;
        }
        // A generic tense marker alone must not qualify. Require both
        // the bare approved event and its completed form to agree.
        if self.past
            && event().is_some_and(|[bare, done]| {
                done >= 0.62
                    && ((bare >= 0.56 && trigger >= 0.40)
                        || (bare >= 0.50 && done - bare >= 0.10 && done - action >= 0.10))
            })
        {
            return true;
        }
        if trigger < 0.40 || combined < 0.50 {
            return false;
        }
        (self.sufficiency && action >= 0.58 && action - trigger >= 0.10)
            || (self.prevention
                && action >= 0.55
                && action - trigger >= 0.05
                && ["避免", "防止", "预防"].iter().any(|p| summary.contains(p)))
    }
}

// A past event followed by a question about a different subject is
// background. Require a reference back to the event or a joint request.
pub(super) fn related_question(tail: &str) -> bool {
    let lower = tail.trim().to_ascii_lowercase();
    [
        "what else",
        "what should",
        "what must",
        "what do",
        "which",
        "how do",
        "how can",
        "how should",
        "any ",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
        && lower.split(|c: char| !c.is_ascii_alphabetic()).any(|w| {
            matches!(
                w,
                "it" | "this" | "that" | "next" | "else" | "change" | "each" | "now"
            )
        })
}

fn event_request(task: &str) -> bool {
    if let Some((_, tail)) = task.split_once(". ")
        && related_question(tail)
    {
        return true;
    }
    let lower = task.to_ascii_lowercase();
    !task.contains(['?', '.', ',']) && !lower.contains(" and ")
        || lower.contains(" and ")
            && lower
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|w| matches!(w, "required" | "expected" | "each" | "respectively"))
}

pub(super) fn past_action(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    if words.len() > 14
        || lower.contains("n't")
        || text.contains(['?', ',', '.', ';'])
        || words.iter().any(|w| {
            matches!(
                *w,
                "if" | "not"
                    | "never"
                    | "unless"
                    | "without"
                    | "before"
                    | "when"
                    | "and"
                    | "or"
                    | "whether"
                    | "until"
                    | "assuming"
            )
        })
    {
        return false;
    }
    let words = words.strip_suffix(&["now"]).unwrap_or(&words);
    let past = |verb: &str| verb.len() >= 5 && verb.ends_with("ed");
    match words {
        ["we" | "i", tail @ ..] => {
            let mut words = tail
                .iter()
                .skip_while(|w| matches!(**w, "have" | "already" | "just" | "recently"));
            words.next().is_some_and(|w| past(w)) && words.next().is_some()
        }
        [subject @ .., "was" | "were" | "been" | "is" | "are", verb] => {
            !subject.is_empty() && past(verb)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_actions_require_an_applicable_follow_up() {
        let supports = |task, part| {
            Intent::classify(task, part).supports(
                [0.46, 0.52, 0.56],
                "更新依赖时提交锁文件",
                || Some([0.59, 0.67]),
            )
        };
        assert!(supports(
            "We updated a package. What should accompany this change?",
            "We updated a package"
        ));
        assert!(supports(
            "The library has been updated. What else is required?",
            "The library has been updated"
        ));
        assert!(!supports(
            "We updated a package. Who owns the calendar?",
            "We updated a package"
        ));
        for input in [
            "If we updated a package",
            "We have not updated a package",
            "We planned",
            "We haven't updated it",
            "Updating the package",
        ] {
            assert!(!supports(input, input), "{input}");
        }
        let intent = Intent::classify("We updated a dependency", "We updated a dependency");
        assert!(!intent.supports([0.48, 0.55, 0.58], "", || Some([0.35, 0.85])));
        assert!(!intent.supports([0.48, 0.55, 0.58], "", || None));
    }

    #[test]
    fn intention_alone_cannot_supply_an_unrelated_rule() {
        let task = "How can we prevent data loss?";
        let intent = Intent::classify(task, task);
        assert!(intent.supports([0.45, 0.53, 0.58], "迁移时备份以避免数据丢失", || None));
        assert!(
            !intent.supports([0.45, 0.53, 0.58], "在每次部署前完成检查", || {
                None
            })
        );
        assert!(!intent.supports([0.35, 0.41, 0.48], "避免延迟", || None));
        let task = "Is a local backup enough before the migration?";
        let intent = Intent::classify(task, task);
        assert!(intent.supports([0.45, 0.55, 0.60], "迁移前备份", || None));
        assert!(!intent.supports([0.55, 0.55, 0.60], "迁移前备份", || None));
    }

    #[test]
    fn passive_result_with_optional_time_marker() {
        assert!(past_action("The service is updated now"));
        assert!(past_action("Two services are updated"));
        assert!(!past_action("The service is not updated now"));
    }
}
