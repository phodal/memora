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
            for clause in clauses(sentence).map(str::trim) {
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
        for (i, _) in s.char_indices() {
            let rest = &s[i..];
            if let Some(sep) = [
                "以及", "并且", "同时", "另外", "还有", "然后", "、", "，", ", ", " and ", "和",
                "与", "并",
            ]
            .into_iter()
            .find(|sep| rest.starts_with(sep))
            {
                let part = &s[..i];
                if (sep == "并"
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
}
