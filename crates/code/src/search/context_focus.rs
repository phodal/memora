//! Give the question its own lexical views without changing the request
//! used for scope, literal matching, full-text retrieval or source windows.
use super::{Hit, context::TARGET_FILES, function_word, intent, stem, terms};
use std::{cell::LazyCell, collections::HashSet};

// Only consider a shorter, standalone statement. Leave clauses, mixed-script
// identifiers, numbers, negation and code punctuation attached to the question.
fn peripheral(statement: &str, question: &str) -> bool {
    let Some(text) = statement
        .trim()
        .strip_suffix(['.', '。', '!', '！', '?', '？'])
    else {
        return false;
    };
    if text.is_empty()
        || text.chars().count() >= question.chars().count()
        || text.chars().any(|c| !c.is_alphabetic() && c != ' ')
        || text.chars().skip(1).any(char::is_uppercase)
        || (text.chars().any(super::han) && text.bytes().any(|b| b.is_ascii_alphabetic()))
    {
        return false;
    }
    let lower = text.to_ascii_lowercase();
    // Some restrictive adverbs and subordinators have no grammar tag. A
    // later preposition or article must not turn their scope into filler.
    if matches!(
        lower.split_ascii_whitespace().next(),
        Some("only" | "unless" | "until" | "before" | "while" | "provided" | "assuming")
    ) || lower.starts_with(['只', '仅'])
        || lower.starts_with("除非")
    {
        return false;
    }
    // Pronouns alone cannot establish that an opening question is filler.
    // Every word must belong to the request for help.
    let question_lead = statement.trim().ends_with(['?', '？']);
    if question_lead && !assistance(&lower) {
        return false;
    }
    let mut rest = lower.as_str();
    let mut prose = false;
    while !rest.is_empty() {
        let (len, tag) = intent::token(rest);
        let connective = function_word(&rest[..len]);
        if matches!(tag, "neg" | "wh" | "wh-det")
            || (rest.len() == lower.len() && (tag == "adp" || (connective && !question_lead)))
        {
            return false;
        }
        // A final Han character alone can also be part of a noun or verb.
        prose |= len < rest.len() && (connective || matches!(tag, "adp" | "aux"));
        rest = &rest[len..];
    }
    // Bare terms and terse failure reports may carry all the useful context.
    prose
}

fn assistance(text: &str) -> bool {
    let (len, tag) = intent::token(text);
    if tag != "aux" {
        return false;
    }
    let mut rest = text[len..].trim();
    if text.chars().any(super::han) {
        if !rest.contains('帮') || !rest.contains(['我', '你']) {
            return false;
        }
        while !rest.is_empty() {
            let Some(tail) = [
                "请", "你", "帮", "我", "们", "看", "查", "确认", "一下", "这个", "吗", "呢",
            ]
            .iter()
            .find_map(|word| rest.strip_prefix(word)) else {
                return false;
            };
            rest = tail.trim_start();
        }
        return true;
    }
    let mut personal = false;
    let mut request = false;
    for word in rest.split_ascii_whitespace() {
        match word {
            "you" | "me" | "us" => personal = true,
            "help" | "check" | "confirm" | "explain" => request = true,
            "please" | "this" | "that" | "it" | "for" => (),
            _ => return false,
        }
    }
    personal && request
}

pub(super) fn question<'a>(task: &'a str, hits: &[Hit], translate: bool) -> &'a str {
    let Some((i, mark)) = task.rmatch_indices(['?', '？']).next() else {
        return task;
    };
    let (before, tail) = task.split_at(i + mark.len());
    let (lead, middle) = before[..i]
        .match_indices(['.', '。', '!', '！', '?', '？'])
        .find(|(i, mark)| *mark != "." || before[i + 1..].starts_with(char::is_whitespace))
        .map_or(("", before), |(i, mark)| before.split_at(i + mark.len()));
    // Keep an outer sentence that reinforces the question or describes a
    // specific result. A common word in several unrelated hits gets one vote.
    let central = LazyCell::new(|| crate::dictionary::ordered_terms(middle, translate).1);
    let repeated = LazyCell::new(|| {
        central
            .iter()
            .flatten()
            .map(|w| stem(w))
            .collect::<HashSet<_>>()
    });
    let labels = LazyCell::new(|| {
        hits.iter()
            .take(2 * TARGET_FILES)
            .map(|h| terms(&format!("{} {}", h.location.path, h.location.name)))
            .collect::<Vec<_>>()
    });
    let weak = |sentence: &str| {
        if !peripheral(sentence, middle.trim())
            || central.iter().filter(|g| !g.is_empty()).nth(1).is_none()
            || repeated.len() < 2
        {
            return false;
        }
        let (_, mut groups) = crate::dictionary::ordered_terms(sentence, translate);
        groups.retain(|g| !g.is_empty());
        groups.sort_unstable();
        groups.dedup();
        let matches = |words: &HashSet<&str>| {
            groups
                .iter()
                .filter(|g| g.iter().any(|w| words.contains(stem(w))))
                .take(2)
                .count()
        };
        if matches(&repeated) == 2 {
            return false;
        }
        !labels.iter().any(|label| {
            let count = matches(&label.split_whitespace().map(stem).collect());
            count == 2 || (count == 1 && groups.len() <= 2)
        })
    };
    let start = if weak(lead) { lead.len() } else { 0 };
    let end = if weak(tail) { before.len() } else { task.len() };
    task[start..end].trim()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::literal::line_hit;

    #[test]
    fn ungrounded_surrounding_statements_do_not_set_the_topic() {
        let q = "Where is the outgoing parcel weight checked?";
        let request = format!("I am curious. {q} Please keep it brief for me.");
        assert_eq!(question(&request, &[], false), q);
        let scoped = format!("Only on unix. {q}");
        let request = format!("{scoped} Please keep it brief for me.");
        assert_eq!(question(&request, &[], false), scoped);
        let q = "队列中的文件在哪里进行批量处理？";
        let request = format!("我想了解详情。{q} 希望能简单说明。");
        assert_eq!(question(&request, &[], true), q);
    }

    #[test]
    fn distinguish_an_offer_of_help_from_a_second_technical_question() {
        for (lead, q, translate) in [
            (
                "Can you help me? ",
                "Where is the outgoing parcel weight checked?",
                false,
            ),
            ("能帮我看看吗？", "队列中的文件在哪里进行批量处理？", true),
            (
                "可以帮我确认一下吗？",
                "队列中的文件在哪里进行批量处理？",
                true,
            ),
            (
                "Would you please check it? ",
                "Where is the outgoing parcel weight checked?",
                false,
            ),
        ] {
            let task = format!("{lead}{q}");
            assert_eq!(question(&task, &[], translate), q);
        }
        for q in [
            "Can you compress logs? Where is the outgoing parcel weight checked?",
            "Who checks this? Where is the outgoing parcel weight checked?",
            "Can you skip this on Linux? What is the minimum supported queue size?",
            "Could you check it on unix? What is the minimum supported queue size?",
            "Can you make this thread safe? Where are pending queue writes committed?",
            "Can you help me preserve ordering? Where are pending queue writes committed?",
            "能帮我确认线程安全吗？队列中的文件在哪里进行批量处理？",
            "调用哪种缓存？队列中的文件在哪里进行批量处理？",
        ] {
            assert_eq!(question(q, &[], true), q);
        }
    }

    #[test]
    fn retain_constraints_even_when_they_are_shorter_than_the_question() {
        for q in [
            "Queue::flush(). Where are pending changes applied?",
            "On unix. Where are pending changes applied?",
            "Only on unix. Where are pending changes applied?",
            "Where are pending changes applied? Only on unix.",
            "Where are pending changes applied? Not on mobile.",
            "Where are pending changes applied? Use 64 bits.",
            "When offline, where are pending changes applied?",
            "If empty, skip. Where are pending changes applied?",
            "If empty. Where are pending changes applied?",
            "Unless the queue is empty. Where are pending changes applied?",
            "Where are pending changes applied? Until the queue is empty.",
            "Batch workers stalled. Where are pending changes applied?",
            "请求超时。缓存里的文件会在哪一步被批量保存？",
            "仅在离线时。缓存里的文件会在哪一步被批量保存？",
            "缓存里的文件会在哪一步被批量保存？除非队列已经为空。",
            "遇到异常时不能写入。缓存里的文件会在哪一步被批量保存？",
            "在 macOS 下。缓存里的文件会在哪一步被批量保存？",
            "I am curious. Why?",
            "I am curious. Where and when was this?",
            "Find pending changes. Include the checks.",
            "A `?` appears. Inspect the handler.",
        ] {
            assert_eq!(question(q, &[], true), q);
        }
    }

    #[test]
    fn paths_names_and_repeated_concepts_can_ground_a_short_statement() {
        let main = "Where does an expired parcel get discarded?";
        let hits = [line_hit(
            "mobile/session.rs",
            "expire_token",
            1,
            String::new(),
        )];
        for s in [
            "Mobile is affected.",
            "Session token renewal is relevant.",
            "Expired parcel is relevant.",
        ] {
            let task = format!("{s} {main}");
            assert_eq!(question(&task, &hits, false), task);
        }
        // Do not assemble a match from unrelated files.
        let split = [
            line_hit("session.rs", "save", 1, String::new()),
            line_hit("token.rs", "read", 1, String::new()),
        ];
        let task = format!("Session token renewal is relevant. {main}");
        assert_eq!(question(&task, &split, false), main);
    }
}
