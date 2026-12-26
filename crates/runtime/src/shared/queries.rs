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
    // Each contextual query must agree with its own original, never another clause.
    pub contextual: Vec<(usize, String)>,
}

impl<'a> Inputs<'a> {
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
        let mut focus = Vec::new();
        let mut parents = Vec::new();
        for sentence in task
            .split(['。', '！', '？', '\n', '?', '!', '；', ';'])
            .map(str::trim)
        {
            if focus.len() == MAX_PARTS {
                break;
            }
            if script(sentence) == Script::Other || excluded(sentence) {
                continue;
            }
            if sentence.len() <= 512
                && let Some(i) = raw.iter().position(|s| *s == sentence)
            {
                parents.push(i);
            }
            for clause in clauses(sentence) {
                let clause = clause.trim();
                if script(clause) == Script::Other || clause.len() > 512 {
                    continue;
                }
                let i = raw.iter().position(|s| *s == clause).unwrap_or_else(|| {
                    raw.push(clause);
                    raw.len() - 1
                });
                if !focus.contains(&i) {
                    focus.push(i);
                }
                if focus.len() == MAX_PARTS {
                    break;
                }
            }
        }
        // A comma can separate the condition from its object. Use spare
        // capacity for the parent sentence without displacing a third intent.
        for i in parents {
            if focus.len() < MAX_PARTS && !focus.contains(&i) {
                focus.push(i);
            }
        }
        let contextual = focus
            .into_iter()
            .filter(|&i| english && script(raw[i]) == Script::Han)
            .map(|i| (i, format!("在项目中，{}", raw[i])))
            .collect();
        Self {
            raw,
            sentence_count,
            contextual,
        }
    }

    pub fn texts(&self) -> Vec<&str> {
        self.raw
            .iter()
            .copied()
            .chain(self.contextual.iter().map(|(_, s)| s.as_str()))
            .collect()
    }
}

// Avoid turning an excluded subject into a standalone positive query.
fn excluded(sentence: &str) -> bool {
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
        assert_eq!(inputs.contextual.len(), 3);
        assert!(inputs.texts().len() <= 10);
        for (i, text) in inputs.contextual {
            assert_eq!(text, format!("在项目中，{}", inputs.raw[i]));
        }
        let inputs = Inputs::new("代码审查和代码审查", false);
        assert_eq!(inputs.texts(), ["代码审查和代码审查", "代码审查"]);
        let inputs = Inputs::new("Run the checks and review the docs", true);
        assert_eq!(&inputs.raw[1..], ["Run the checks", "review the docs"]);
        assert!(inputs.contextual.is_empty());
    }

    #[test]
    fn avoid_encoding_duplicate_chinese_questions_and_bound_context_size() {
        let inputs = Inputs::new("如何评审代码？", true);
        assert_eq!(inputs.texts(), ["如何评审代码", "在项目中，如何评审代码"]);
        let long = "如何评审代码".repeat(100);
        assert_eq!(Inputs::new(&long, true).texts(), [&long]);
    }

    #[test]
    fn skip_expansion_for_exclusions_and_keep_compounds() {
        for task in [
            "检查布局，不要检查文档",
            "Review changes without touching docs and tests",
        ] {
            assert_eq!(Inputs::new(task, true).texts(), [task]);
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
