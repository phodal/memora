//! Separate the recurring event from the purpose of an approved rule.
//! Only the event text itself is reused, never a translation or transcript.
use super::Rule;

pub(super) fn recurring_event(rule: &Rule) -> Option<&str> {
    if !rule.english() {
        return None;
    }
    event_in(&rule.content)
}

fn event_in(text: &str) -> Option<&str> {
    let lower = text.to_ascii_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    if words.iter().any(|w| {
        matches!(
            *w,
            "not" | "never" | "except" | "unless" | "without" | "only" | "if"
        )
    }) {
        return None;
    }
    let mut events = words.windows(2).filter(|pair| {
        matches!(pair[0], "with" | "for" | "after" | "on" | "upon")
            && matches!(pair[1], "each" | "every")
    });
    let prefix = events.next()?;
    if events.next().is_some() {
        return None;
    }
    let (_, tail) = lower.split_once(&format!(" {} {} ", prefix[0], prefix[1]))?;
    let event = tail
        .split_once(" to ")
        .map_or(tail, |(event, _)| event)
        .trim_end_matches('.');
    let mut count = 0;
    for word in event.split_whitespace() {
        if matches!(
            word,
            "and" | "or" | "when" | "that" | "before" | "after" | "in" | "with"
        ) || !word.chars().all(|c| c.is_ascii_alphabetic() || c == '-')
        {
            return None;
        }
        count += 1;
    }
    let start = text.len() - tail.len();
    (count > 0 && count <= 5).then(|| &text[start..start + event.len()])
}

// The auxiliary event can complete a separate, affirmative action. A
// prospective task, a bare topic or a time reference alone is insufficient.
pub(super) fn completed(clause: &str) -> bool {
    if clause.contains([
        '没', '未', '不', '否', '吗', '？', '?', '的', '，', ',', '。', '；', ';',
    ]) || ["如果", "假如", "为了"].iter().any(|w| clause.contains(w))
    {
        return false;
    }
    clause
        .split_once('了')
        .is_some_and(|(verb, object)| !verb.is_empty() && !object.is_empty())
        || clause
            .split_once('已')
            .is_some_and(|(_, action)| action.chars().count() >= 3)
}

// The completion prefix can match unrelated finished work. Require the
// bare approved event to agree, and an improvement over the whole rule.
pub(super) fn supports(
    [trigger, combined, summary]: [f32; 3],
    focus: f32,
    [event, completed]: [f32; 2],
) -> bool {
    // The bare noun can describe something merely mentioned. For a weak
    // noun match, adding the completion context must improve the match.
    event >= 0.50
        && (event >= 0.70 || completed - event >= 0.08)
        && completed >= 0.65
        && completed - combined.max(summary) >= 0.15
        && focus >= 0.50
        && trigger >= 0.35
        && combined.min(summary) >= 0.40
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retain_only_an_unambiguous_recurring_event() {
        assert_eq!(
            event_in("Archive the manifest with each API rollout to assist recovery"),
            Some("API rollout")
        );
        assert_eq!(
            event_in("Record a checkpoint AFTER EVERY schema migration."),
            Some("schema migration")
        );
        for text in [
            "Review every patch",
            "Do not notify on each deploy",
            "Check permissions for every change unless approved",
            "Rebuild after every export and import",
            "Tag with each release for every customer",
            "Tag with each release in staging",
            "Audit on each .",
        ] {
            assert_eq!(event_in(text), None, "{text}");
        }
    }

    #[test]
    fn event_alone_or_a_conditional_clause_cannot_promote_a_rule() {
        assert!(completed("执行了数据库迁移"));
        assert!(completed("已经同步配置"));
        for text in [
            "没有执行迁移",
            "为了执行迁移",
            "如果执行了迁移",
            "执行了迁移吗",
            "执行了迁移的次数",
        ] {
            assert!(!completed(text));
        }
        assert!(supports([0.48; 3], 0.53, [0.58, 0.70]));
        assert!(!supports([0.32, 0.48, 0.50], 0.53, [0.58, 0.90]));
        assert!(!supports([0.48; 3], 0.53, [0.42, 0.90]));
        assert!(!supports([0.48; 3], 0.53, [0.64, 0.67]));
        assert!(!supports([0.48; 3], 0.39, [0.58, 0.90]));
        assert!(!supports([0.48; 3], 0.53, [0.58, 0.52]));
        assert!(!supports([0.58; 3], 0.53, [0.58, 0.66]));
    }
}
