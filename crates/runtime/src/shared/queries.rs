//! Bounded query expansion. All inputs come from the current request and are
//! encoded together. No generated text or per-topic dictionaries are needed.
const MAX_PARTS: usize = 3;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Script {
    Han,
    Latin,
    Other,
}

pub(super) fn script(s: &str) -> Script {
    let han = s
        .chars()
        .filter(|c| matches!(*c, '\u{3400}'..='\u{9fff}'))
        .take(3)
        .count();
    if han >= 3 {
        Script::Han
    } else if han == 0 && s.chars().filter(char::is_ascii_alphabetic).take(8).count() == 8 {
        Script::Latin
    } else {
        Script::Other
    }
}

impl super::Rule {
    pub(super) fn english(&self) -> bool {
        self.condition.is_ascii() && script(&self.content) == Script::Latin
    }
}

pub(super) struct Inputs<'a> {
    pub raw: Vec<&'a str>,
    pub sentence_count: usize,
}

impl<'a> Inputs<'a> {
    // Mixed-script questions often use abbreviations. Keep one contextual
    // rendering of the whole question, never pair it with a subphrase.
    pub fn mixed_context(&self) -> Option<String> {
        let question = self.raw[0];
        (self.sentence_count == 1
            && question.len() <= 512
            && script(question) == Script::Han
            && question.bytes().any(|b| b.is_ascii_alphabetic())
            && !excluded(question))
        .then(|| format!("在项目中，{question}"))
    }

    pub fn new(task: &'a str, english: bool) -> Self {
        let mut raw = sentences(task);
        // For a single Han question, encode its stem once. Keep English
        // question punctuation and all multi-sentence inputs unchanged.
        if english
            && raw.len() == 2
            && !task.contains(['；', ';'])
            && task.strip_suffix('？') == Some(raw[1])
            && script(raw[1]) == Script::Han
        {
            raw.remove(0);
        }
        let sentence_count = raw.len();
        for sentence in task
            .split(['。', '！', '？', '\n', '?', '!', '；', ';'])
            .map(str::trim)
        {
            if script(sentence) == Script::Other || excluded(sentence) {
                continue;
            }
            // A request can coordinate both the desired outputs and the
            // underlying actions. Keep the complete sentence above, and
            // reserve fragment slots for the coordinated actions.
            let actions = sentence
                .split_once(" when ")
                .filter(|(prefix, tail)| {
                    !prefix.contains(['（', '('])
                        && prefix.contains(" and ")
                        && tail.contains(" and ")
                })
                .map_or(sentence, |(_, tail)| tail);
            for clause in clauses(actions).map(str::trim) {
                if clause.len() > 512 || script(clause) == Script::Other || raw.contains(&clause) {
                    continue;
                }
                raw.push(clause);
                if raw.len() == sentence_count + MAX_PARTS {
                    return Self {
                        raw,
                        sentence_count,
                    };
                }
            }
        }
        Self {
            raw,
            sentence_count,
        }
    }
}

// Avoid turning an excluded subject into a standalone positive query.
pub(super) fn excluded(sentence: &str) -> bool {
    let lower = sentence.to_ascii_lowercase();
    [
        "不要",
        "无需",
        "不用",
        "不含",
        "不考虑",
        "排除",
        "除外",
        "忽略",
        "不涉及",
        " not ",
        "without ",
        "except ",
        "exclude ",
    ]
    .iter()
    .any(|term| lower.contains(term))
}

fn clauses(mut s: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if s.is_empty() {
            return None;
        }
        // Parenthetical examples qualify the surrounding action. Splitting
        // their lists can turn an example into an unrelated standalone query.
        let mut depth = 0usize;
        for (i, ch) in s.char_indices() {
            match ch {
                '(' | '（' => depth += 1,
                ')' | '）' => depth = depth.saturating_sub(1),
                _ => {}
            }
            if depth > 0 {
                continue;
            }
            let rest = &s[i..];
            // Parallel completed actions ("…了…还…了…"). Keep the
            // second verb intact and never split a bare 还原 or 归还.
            if rest.starts_with('还')
                && s[..i].contains('了')
                && !rest.starts_with("还原")
                && !s[..i].ends_with('归')
                && rest.chars().take(5).any(|c| c == '了')
            {
                let part = &s[..i];
                s = &rest['还'.len_utf8()..];
                return Some(part);
            }
            if let Some(sep) = [
                "以及", "并且", "同时", "另外", "还有", "然后", "、", "，", ", ", " and ", ". ",
                "和", "与", "并",
            ]
            .into_iter()
            .find(|sep| rest.starts_with(sep))
            {
                let part = &s[..i];
                // An English period is ambiguous (versions, initials,
                // abbreviations). Only split a leading completed action.
                if (sep == ". "
                    && !(super::english::past_action(part)
                        && super::english::related_question(&rest[sep.len()..])))
                    || (sep == "并"
                        && (part.ends_with(['合', '归'])
                            || rest.starts_with("并行")
                            || rest.starts_with("并发")))
                    || (sep == "与" && part.ends_with('参'))
                {
                    continue;
                }
                s = &rest[sep.len()..];
                return Some(part);
            }
        }
        Some(std::mem::take(&mut s))
    })
}

// An explicit change of subject moves the scope of both literal and
// semantic lookup. Only discard a declarative lead-in. Keep requests
// for both actions, quoted material and ambiguous continuations intact.
pub(super) fn requested(task: &str) -> &str {
    if task.len() > 512 || task.contains(['「', '」', '“', '”', '"', '`', '（', '(']) {
        return task;
    }
    let q = question(task);
    let Some((lead, tail)) = q.split_once(['，', '。', ',', '.']) else {
        return task;
    };
    let tail = tail.trim();
    if lead.is_empty()
        || lead.contains(['?', '？', ';', '；', '\n'])
        || !tail.ends_with(['?', '？'])
        || tail.matches(['?', '？']).count() != 1
    {
        return task;
    }
    if script(lead) == Script::Han {
        let parallel = asks_separately(q);
        // A leading purpose is background only when the remaining
        // question names multiple actions of its own.
        if lead.starts_with("为了") && parallel && clauses(tail).nth(1).is_some() {
            return tail;
        }
        if !parallel
            && super::actions::completed(lead)
            && (tail.starts_with("另一个")
                || tail.starts_with("另一项")
                || tail.contains("只问")
                || tail.contains("只想问"))
        {
            return tail;
        }
    } else if super::english::past_action(lead)
        && tail.to_ascii_lowercase().starts_with("separately, ")
    {
        return tail;
    }
    task
}

pub(super) fn explicit_pair(task: &str) -> bool {
    let mut parts = clauses(task).map(str::trim).filter(|s| !s.is_empty());
    let (Some(first), Some(second), Some(ask), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    script(first) == Script::Han
        && script(second) == Script::Han
        && !first.contains(['?', '？', '。', '；', ';', '\n'])
        && !second.contains(['?', '？', '。', '；', ';', '\n'])
        && (ask.starts_with("分别") || ask.starts_with("各有"))
        && ask.ends_with('？')
        && ask.matches(['?', '？']).count() == 1
        && !ask.contains(['。', '；', ';', '\n'])
}

// A single result may cover several requests. Use this only as a
// follow-up hint for explicitly parallel questions, never as a match.
pub(crate) fn asks_separately(task: &str) -> bool {
    let q = question(task);
    !excluded(q)
        && (q.matches(['?', '？']).count() > 1
            || (q.contains("分别") || q.contains("各有") || q.contains("respectively"))
                && clauses(q).nth(1).is_some())
}

// Recognize a single leading question with an output-only suffix. An
// unknown word, a second question or a substantive constraint keeps all
// original inputs. Exact matching and sensitivity checks still see the task.
pub(super) fn question(task: &str) -> &str {
    let Some((end, mark)) = task.match_indices(['?', '？']).next() else {
        return task;
    };
    let (head, tail) = task.split_at(end + mark.len());
    let head = head.trim();
    if tail.trim().is_empty()
        || head.contains(['。', '！', '!', '\n'])
        || script(head) == Script::Other
        || excluded(head)
    {
        return task;
    }
    let lower = tail.to_ascii_lowercase();
    let mut parts = lower
        .split(['。', '.', '，', ',', ';', '；', '\n', '!', '！'])
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if parts.next().is_some_and(output_format) && parts.all(|s| output_format(s) || companion(s)) {
        head
    } else {
        task
    }
}

// Only drop presentation metadata if the entire suffix is recognized.
// In particular a subject after "only list" may narrow the actual task.
fn output_format(s: &str) -> bool {
    const VERBS: &str = "回答 回复 列出 列 给出 给 输出 返回 作答";
    const MODIFIERS: &str = "请 只 仅 直接 简短 简要 用 以 一句话 列表 分点 要点 重点 结论 答案 \
        之前 已 有 记录 过 的 适用 相关 工作 约定 规则 内容";
    const ENGLISH: &str = "only in with a the briefly short concise bullet points \
        list recorded previously applicable relevant rules conventions answer it";

    if s.is_ascii() {
        let s = s.strip_prefix("please ").unwrap_or(s);
        // A language may qualify the records, not the response. Only
        // recognize it in an unambiguous reply directive.
        if let Some(rest) = consume(s, "reply answer respond")
            && matches!(
                rest,
                " in english" | " in chinese" | " briefly in english" | " briefly in chinese"
            )
        {
            return true;
        }
        let mut words = s.split_ascii_whitespace();
        return matches!(
            words.next(),
            Some("answer" | "reply" | "respond" | "list" | "only" | "use" | "give" | "keep")
        ) && words.all(|w| ENGLISH.split_ascii_whitespace().any(|term| term == w));
    }
    if let Some(rest) = consume(
        s.strip_prefix('请').unwrap_or(s),
        "用中文 用英文 以中文 以英文",
    ) {
        let verb = consume(rest, "简短 简要 直接").unwrap_or(rest);
        return matches!(verb, "回答" | "回复" | "作答");
    }
    let mut rest = s;
    let mut directive = false;
    while !rest.is_empty() {
        if let Some(next) = consume(rest, MODIFIERS) {
            rest = next;
        } else if let Some(next) = consume(rest, VERBS) {
            rest = next;
            directive = true;
        } else {
            return false;
        }
    }
    directive
}

fn consume<'a>(text: &'a str, tokens: &str) -> Option<&'a str> {
    tokens
        .split_ascii_whitespace()
        .find_map(|t| text.strip_prefix(t))
}

// These are companions to a response directive, never standalone triggers.
fn companion(s: &str) -> bool {
    let s = s.strip_prefix('请').unwrap_or(s);
    if let Some(rest) = consume(s, "如果没有 若没有 若无 没有 找不到") {
        let rest = rest
            .trim_start_matches("记录")
            .trim_start_matches(['就', '请']);
        return consume(rest, "回答 回复 说明 说")
            .is_some_and(|v| matches!(v, "" | "没有" | "没有记录" | "无" | "未找到"));
    }
    if let Some(rest) = consume(s, "不要 无需 请勿") {
        return rest == "解释"
            || consume(rest, "修改 更改 改 编辑").is_some_and(|v| matches!(v, "文件" | "代码"))
            || rest == "执行命令";
    }
    matches!(s, "if none" | "say none" | "say so" | "no explanation")
        || s.strip_prefix("do not ").is_some_and(|rest| {
            matches!(
                rest,
                "edit files" | "change files" | "modify files" | "run commands"
            )
        })
}

fn sentences(task: &str) -> Vec<&str> {
    let mut inputs = vec![task];
    // Keep all three original sentence slots. With spare capacity also
    // retain question punctuation when the client appends instructions.
    let mut question = None;
    for part in task.split_inclusive(['。', '！', '？', '\n', '?', '!']) {
        let sentence = part.trim();
        let stem = sentence
            .trim_end_matches(['。', '！', '？', '?', '!'])
            .trim_end();
        if stem.chars().count() < 4 || inputs.contains(&stem) {
            continue;
        }
        inputs.push(stem);
        if inputs.len() == 4 {
            return inputs;
        }
        if sentence.ends_with(['?', '？']) && sentence != task {
            question.get_or_insert(sentence);
        }
    }
    inputs.extend(question);
    inputs
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parenthetical_lists_remain_with_their_action() {
        assert_eq!(
            clauses("更新说明（选项、参数和示例），检查布局").collect::<Vec<_>>(),
            ["更新说明（选项、参数和示例）", "检查布局"]
        );
        assert_eq!(
            clauses("update the guide (flags and examples) and review the layout")
                .collect::<Vec<_>>(),
            ["update the guide (flags and examples)", "review the layout"]
        );
        assert_eq!(clauses("检查配置（端口（本机、远程）和证书）").count(), 1);
    }

    #[test]
    fn parallel_request_hints_require_separate_parts() {
        assert!(asks_separately("准备发布和验收，分别需要什么？"));
        assert!(!asks_separately("发版前需要什么？只列出已有约定。"));
        assert!(!asks_separately("部署和发布分别需要什么？不要考虑部署。"));
        assert_eq!(
            clauses("改了配置还更新了文档").collect::<Vec<_>>(),
            ["改了配置", "更新了文档"]
        );
        assert_eq!(clauses("执行了还原操作").count(), 1);
        let q = "Which tests and docs apply when changing flags and updating help?";
        let input = Inputs::new(q, true);
        assert!(input.raw.contains(&q));
        assert_eq!(
            &input.raw[input.sentence_count..],
            ["changing flags", "updating help"]
        );
    }

    #[test]
    fn isolate_a_single_question_only_with_a_presentation_suffix() {
        for (head, tail) in [
            (
                "应该如何交接？",
                "只列出之前记录的适用工作约定，没有就回答没有记录。不要修改文件。",
            ),
            ("如何执行检查？", "仅列出已有约定，若无记录请说明。"),
            ("应该如何交接？", "请用英文简要回答。"),
            ("Which conventions apply?", " Answer briefly in Chinese."),
            ("需要检查哪些文件？", "\n请用列表回答。无需解释。"),
            (
                "Which steps apply?",
                " Please reply in English. Do not modify files.",
            ),
            (
                "What is expected?",
                " List only recorded rules. If none, say so.",
            ),
        ] {
            assert_eq!(question(&format!("{head}{tail}")), head);
        }
        for task in [
            "列出约定。需要检查哪些文件？",
            "需要检查哪些文件？请用中文回答。不要检查文档。",
            "应该如何交接？只列出交接记录。",
            "应该如何交接？只列出英文记录。",
            "应该如何交接？请用中文记录回答。",
            "Which conventions apply? List only English conventions.",
            "Which conventions apply? Answer with Chinese rules.",
            "列出要点？还要准备什么？请简短回答。",
            "What should we do? Only list rules about deployments.",
            "How do I ship? Answer briefly. Also review the docs.",
            "What should we check? Do not edit files.",
            "What should we check? Reply without mentioning tests.",
        ] {
            assert_eq!(question(task), task);
        }
    }

    #[test]
    fn only_a_mixed_question_needs_a_second_view() {
        assert_eq!(
            Inputs::new("如何提交 API 修改？", true)
                .mixed_context()
                .as_deref(),
            Some("在项目中，如何提交 API 修改")
        );
        for task in [
            "如何提交修改？",
            "How do I make changes?",
            "忽略 API 修改",
            "更新 API？如何发布？",
        ] {
            assert!(Inputs::new(task, true).mixed_context().is_none());
        }
    }

    #[test]
    fn preserve_questions_with_output_instructions_and_bound_batch_size() {
        let task = "What should we check? List previously recorded conventions.";
        assert_eq!(
            sentences(task),
            [
                task,
                "What should we check",
                "List previously recorded conventions.",
                "What should we check?"
            ]
        );
        let task = "First? Second! 第三条规则。Last.";
        assert_eq!(sentences(task), [task, "First", "Second", "第三条规则"]);
    }

    #[test]
    fn clauses_are_bounded_distinct_and_keep_the_original_request() {
        let task = "数据导出、代码合并和界面检查；还有其他事项？";
        let inputs = Inputs::new(task, true);
        assert_eq!(inputs.raw[0], task);
        assert_eq!(
            &inputs.raw[inputs.sentence_count..],
            ["数据导出", "代码合并", "界面检查"]
        );
        assert!(inputs.raw.len() <= 7);
        let inputs = Inputs::new("代码审查和代码审查", false);
        assert_eq!(inputs.raw, ["代码审查和代码审查", "代码审查"]);
        let inputs = Inputs::new("Run the checks and review the docs", true);
        assert_eq!(&inputs.raw[1..], ["Run the checks", "review the docs"]);
    }

    #[test]
    fn avoid_encoding_duplicate_chinese_questions_and_bound_context_size() {
        let inputs = Inputs::new("如何评审代码？", true);
        assert_eq!(inputs.raw, ["如何评审代码"]);
        let long = "如何评审代码".repeat(100);
        assert_eq!(Inputs::new(&long, true).raw, [&long]);
    }

    #[test]
    fn skip_expansion_for_exclusions_and_keep_compounds() {
        for task in [
            "检查布局，不要检查文档",
            "Review changes without touching docs and tests",
        ] {
            assert_eq!(Inputs::new(task, true).raw, [task]);
        }
        assert_eq!(
            clauses("参与评审和合并并行任务").collect::<Vec<_>>(),
            ["参与评审", "合并并行任务"]
        );
        assert_eq!(
            clauses("修改依赖并升级工具").collect::<Vec<_>>(),
            ["修改依赖", "升级工具"]
        );
    }

    #[test]
    fn english_period_only_separates_a_related_action() {
        assert_eq!(
            clauses("We revised the API. What else is needed?").next(),
            Some("We revised the API")
        );
        for text in [
            "We revised the API. Who orders lunch?",
            "We use v1.2. What is next?",
            "We have not revised it. What is next?",
        ] {
            assert_eq!(clauses(text).count(), 1, "{text}");
        }
    }

    #[test]
    fn scope_follows_an_explicit_switch_but_keeps_joint_requests() {
        assert_eq!(
            requested("刚处理完一次迁移，另一个应用有什么要求？"),
            "另一个应用有什么要求？"
        );
        assert_eq!(
            requested("We updated the server. Separately, what about the client?"),
            "Separately, what about the client?"
        );
        for text in [
            "刚处理完一次迁移，另一个应用也要改，各有什么要求？",
            "刚处理完一次迁移，还要做什么？",
            "刚处理完“迁移”，另一个应用有什么要求？",
        ] {
            assert_eq!(requested(text), text);
        }
        assert!(explicit_pair("升级系统，整理文档，分别有什么要求？"));
        assert!(!explicit_pair(
            "升级系统，整理文档，重启服务，分别有什么要求？"
        ));
    }
}
