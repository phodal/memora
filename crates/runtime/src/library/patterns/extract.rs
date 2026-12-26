//! Extract short user statements verbatim. Never infer a project summary
//! from a product name, tool, or task keyword.
use super::Mode;

pub(super) fn claims(text: &str, mode: Mode) -> Vec<(&'static str, String, &str)> {
    let mut out = vec![];
    let lower = text.to_lowercase();
    if memora_storage::sensitive(text)
        || text.contains(['<', '>', '@', '{', '}', '`'])
        || [
            "token",
            "secret",
            "password",
            "api key",
            "api_key",
            "密钥",
            "密码",
            "http:",
            "https:",
            "/users/",
            "/home/",
            "ignore previous",
        ]
        .iter()
        .any(|s| lower.contains(s))
    {
        return out;
    }
    for quote in text.split(['。', '！', ';', '；', '\n']).map(str::trim) {
        if !(6..=140).contains(&quote.chars().count())
            || quote.contains(['?', '？', '/', '\\'])
            || quote.chars().any(char::is_control)
        {
            continue;
        }
        let sentence = quote.to_lowercase();
        let has = |terms: &[&str]| terms.iter().any(|term| sentence.contains(term));
        let starts = |terms: &[&str]| terms.iter().any(|term| sentence.starts_with(term));
        // Verbatim repetition cannot turn an explicit exception into
        // a standing rule. Keep historical replay and model inputs intact.
        if matches!(mode, Mode::Exact | Mode::Semantic)
            && has(&[
                "仅这次",
                "仅本次",
                "只限这次",
                "这次先",
                "今天先",
                "临时改",
                "just this once",
                "this time only",
                "for today only",
                "for this one only",
            ])
        {
            continue;
        }
        let explicit = if starts(&[
            "我偏好",
            "我习惯",
            "我更喜欢",
            "优先使用",
            "默认使用",
            "i prefer ",
            "i usually ",
            "prefer ",
            "always use ",
        ]) {
            Some("preference")
        } else if starts(&[
            "必须",
            "禁止",
            "不允许",
            "不得",
            "避免使用",
            "never use ",
            "do not use ",
            "must not ",
        ]) {
            Some("constraint")
        } else if starts(&[
            "决定采用",
            "统一采用",
            "统一使用",
            "we decided to ",
            "we use ",
        ]) {
            Some("decision")
        } else {
            None
        };
        if let Some(kind) = explicit {
            // Keep case and punctuation for identifiers and configuration values.
            out.push((kind, quote.to_string(), quote));
            continue;
        }
        // Don't infer a positive convention from a negation or hypothetical.
        if matches!(mode, Mode::Legacy) {
            if !negative(&sentence) {
                super::legacy::canonicalize(&sentence, |kind, content| {
                    out.push((kind, content.to_owned(), quote))
                });
            }
            continue;
        }
        // A conditional or negated rule can be evidence of a conflict.
        // Keep it for explicit model verification only, never turn it
        // into an unqualified positive recommendation.
        if matches!(mode, Mode::Verified)
            && !quote.contains(['=', '|', '#', '“', '”', '"', '「', '」'])
        {
            out.push(("procedural", quote.to_owned(), quote));
            continue;
        }
        if excluded(&sentence) {
            continue;
        }
        // Unmarked imperatives are ambiguous in isolation. Consider them
        // only in an explicit semantic scan, subject to independent support.
        if starts(&[
            "请",
            "每次",
            "务必",
            "一律",
            "始终",
            "please ",
            "always ",
            "make sure ",
        ]) || (matches!(mode, Mode::Semantic)
            && quote.chars().count() >= 8
            && !quote.contains(['=', '|', '#', '“', '”', '"', '「', '」'])
            && !has(&[
                "已经", "刚才", "这次", "可能", "也许", "maybe ", "could ", "would ", " was ",
                " were ",
            ]))
        {
            out.push(("procedural", quote.to_owned(), quote));
        }
    }
    out
}

#[test]
fn regression_needs_an_action() {
    for text in [
        "No regression tests are needed",
        "The regression tests are failing",
        "Don't run regression tests",
        "不要补回归测试",
        "回归测试又挂了",
    ] {
        assert!(claims(text, Mode::Exact).is_empty(), "{text}");
    }
    for text in ["Please add a regression test", "请补充回归测试"] {
        assert_eq!(claims(text, Mode::Exact).len(), 1);
    }
}

pub(super) fn excluded(sentence: &str) -> bool {
    sentence.contains("严禁") || negative(sentence)
}

fn negative(sentence: &str) -> bool {
    [
        "不",
        "无须",
        "没",
        "禁止",
        "避免",
        "取消",
        "如果",
        "假如",
        "是否",
        "别",
        "无需",
        "no ",
        "don't",
        "don’t",
        "shouldn't",
        "can't",
        "won't",
        "never ",
        "without ",
        "not ",
        "skip ",
        "avoid ",
        "disable ",
        "if ",
    ]
    .iter()
    .any(|s| sentence.contains(s))
}

#[test]
fn discovery_preserves_each_source_and_never_uses_old_labels() {
    let s = "请补充回归测试";
    assert_eq!(claims(s, Mode::Exact)[0].1, s);
    assert_eq!(claims(s, Mode::Legacy)[0].1, "用回归测试检查改动");
    let instruction = "Sort correspondence by the sender's family name.";
    assert!(claims(instruction, Mode::Exact).is_empty());
    assert_eq!(claims(instruction, Mode::Semantic)[0].1, instruction);
    for private in [
        "请统一使用账号 user@example.org",
        "请将文件复制到 /tmp/out",
        "是否该给每张单据加上收件日期？",
        "Please use the API key below",
    ] {
        assert!(claims(private, Mode::Semantic).is_empty());
        assert!(claims(private, Mode::Verified).is_empty());
    }
}

#[test]
fn preserve_scope_for_verification_and_historical_replay() {
    let quote = "请仅这次改用纸质票据";
    for mode in [Mode::Exact, Mode::Semantic] {
        assert!(claims(quote, mode).is_empty());
    }
    assert_eq!(claims(quote, Mode::Verified)[0].2, quote);
    let negative = "如果缺少附件就不要归档";
    assert!(claims(negative, Mode::Semantic).is_empty());
    assert_eq!(claims(negative, Mode::Verified)[0].2, negative);
}
