//! Separate the recurring event from the purpose of an approved rule.
//! Only the event text itself is reused, never a translation or transcript.
use super::Rule;

pub(super) fn recurring_event(rule: &Rule) -> Option<&str> {
    if rule.english() {
        event_in(&rule.content)
    } else {
        han_event(&rule.content)
    }
}

// Only the leading action in "…时…" is reusable. Do not extract a
// substring out of a conditional, exception, or coordinated action.
fn han_event(text: &str) -> Option<&str> {
    let (event, rest) = text.split_once('时')?;
    if !(3..=12).contains(&event.chars().count())
        || !event.chars().all(|c| matches!(c, '\u{3400}'..='\u{9fff}'))
        || rest.trim_start_matches(['，', ' ']).chars().count() < 3
        || rest.starts_with(['间', '候', '限', '长', '效'])
        || event.ends_with(['同', '临', '超', '定', '计', '耗'])
        || event.contains(['及', '并', '和', '或', '与', '若', '如'])
        || text.contains(['没', '未', '不', '仅', '勿', '禁', '除'])
        || rest.contains('时')
    {
        return None;
    }
    Some(event)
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
        '没', '未', '不', '否', '吗', '？', '?', '，', ',', '。', '；', ';',
    ]) || [
        "如果", "假如", "为了", "准备", "计划", "打算", "将要", "是否", "一旦", "尚待",
    ]
    .iter()
    .any(|w| clause.contains(w))
    {
        return false;
    }
    // A possessive before the completion marker modifies the subject.
    // A nominalized action after it ("…了的…") is not a completed request.
    if let Some((_, tail)) = clause.rsplit_once('的')
        && !tail.contains('已')
        && !tail.ends_with("完毕")
        && !tail.ends_with("完成")
    {
        return false;
    }
    resultative(clause)
        || clause
            .split_once('了')
            .is_some_and(|(verb, object)| !verb.is_empty() && !object.is_empty())
        || clause
            .split_once('已')
            .is_some_and(|(_, action)| action.chars().count() >= 2)
}

// A result complement can precede the object or end the clause. Restrict
// it to a completion marker or a temporal construction ("…完…后").
fn resultative(text: &str) -> bool {
    text.ends_with("完毕")
        || text.ends_with("完成")
        || (text.starts_with('刚') || text.contains('已') || text.ends_with(['后', '了', '啦']))
            && text.contains(['好', '完'])
            && !text.starts_with(['好', '完'])
}

// A leading completed action can also be followed by a question about
// its requirements. Don't promote a background event on an unrelated ask.
pub(super) fn asks_about_action(task: &str) -> bool {
    let Some((head, tail)) = task.split_once(['，', '。', ',']) else {
        return false;
    };
    if head.contains(['？', '?', '；', ';']) || tail.contains(['，', '。', ',', '；', ';']) {
        return false;
    }
    // Require a continuation ("what else ...") or an unqualified
    // question. A new subject asking for its own rules is independent.
    let tail = tail.trim();
    // "按…还…" continues the action under a stated constraint.
    let tail = if tail.starts_with('按') {
        tail.find('还').map_or(tail, |i| &tail[i..])
    } else {
        tail
    };
    let tail = ["之前说", "之前", "原来", "此前", "接下来"]
        .iter()
        .find_map(|prefix| tail.strip_prefix(prefix))
        .unwrap_or(tail);
    (tail.contains("什么") || tail.contains("哪些"))
        && ([
            "做",
            "还要",
            "还欠",
            "还需",
            "还得",
            "有什么",
            "有哪些",
            "需要",
            "要求",
        ]
        .iter()
        .any(|prefix| tail.starts_with(prefix))
            || tail
                .split_once("方面")
                .is_some_and(|(_, rest)| rest.starts_with('还')))
}

pub(super) fn supports_result(
    text: &str,
    [trigger, combined, summary]: [f32; 3],
    focus: f32,
    [bare, done]: [f32; 2],
) -> bool {
    (resultative(text) || text.contains('已') || text.contains('了'))
        && trigger >= 0.35
        && combined.min(summary) >= 0.40
        && bare >= 0.55
        && done >= 0.65
        && done - combined.max(summary) >= 0.10
        && ((focus >= 0.55 && (bare >= 0.60 || done - bare >= 0.08))
            || (bare >= 0.60 && focus >= 0.45 && (resultative(text) || done - bare >= 0.10)))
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

    #[test]
    fn reuse_only_a_single_unqualified_event() {
        assert_eq!(han_event("更新依赖时提交锁文件"), Some("更新依赖"));
        for text in [
            "修改超时时间并重试",
            "下载超时后重试",
            "更新依赖时不要自动合并",
            "若修改接口时更新文档",
            "合并或发布时通知负责人",
            "定时清理缓存",
        ] {
            assert_eq!(han_event(text), None, "{text}");
        }
    }

    #[test]
    fn result_complements_need_completion_and_a_related_question() {
        for text in [
            "刚配好开发环境",
            "刚跑完所有测试",
            "文档已更新",
            "设置完权限后",
            "配置改好了",
        ] {
            assert!(completed(text), "{text}");
        }
        for text in [
            "没有配置好环境",
            "如果跑完了测试",
            "计划更新完文档后",
            "准备配好权限",
            "测试完成了吗",
            "只看完工时间",
        ] {
            assert!(!completed(text), "{text}");
        }
        assert!(asks_about_action("文档已更新，还要做什么？"));
        assert!(!asks_about_action("文档已更新，明天的聚会有什么要求？"));
        assert!(!asks_about_action("文档已更新，下周出差，还有哪些要求？"));
    }

    #[test]
    fn distinguishes_subject_modifiers_from_nominalized_actions() {
        for text in ["系统的迁移已经完成", "资料整理完毕", "界面改好啦"] {
            assert!(completed(text), "{text}");
        }
        for text in ["已完成的迁移", "没有整理完毕", "如果界面改好啦"] {
            assert!(!completed(text), "{text}");
        }
    }
}
