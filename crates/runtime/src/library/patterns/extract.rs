//! Conservative offline extraction. Repeated explicit preferences can be
//! arbitrary text. For paraphrases use narrow action/object pairs, never a
//! single keyword or a model inference about the person.
pub(super) fn claims(text: &str) -> Vec<(&'static str, String, &str)> {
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
        if has(&[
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
        ]) {
            continue;
        }
        let mut add = |kind, summary: &str| out.push((kind, summary.to_owned(), quote));
        if has(&["worktree", "工作树"])
            && has(&[
                "新建",
                "创建",
                "单独",
                "独立",
                "开一个",
                "create a ",
                "new worktree",
                "separate worktree",
            ])
        {
            add("procedural", "为任务创建独立的 Git worktree");
        }
        if has(&[
            "真实",
            "实际",
            "real environment",
            "real data",
            "real device",
        ]) && has(&["验证", "测试", "验收", "test ", "verify ", "validate "])
        {
            add("procedural", "使用真实数据或实际环境验证结果");
        }
        if has(&["复用", "reuse "]) && has(&["组件", "渲染器", "控件", "component", "renderer"])
        {
            add("decision", "复用已有组件或渲染器");
        }
        if has(&[
            "补充回归测试",
            "补回归测试",
            "补对应回归测试",
            "添加回归测试",
            "增加回归测试",
            "执行回归测试",
            "做回归",
            "跑回归",
            "run regression",
            "add regression",
            "add a regression test",
            "run the regression test",
        ]) {
            add("procedural", "用回归测试检查改动");
        }
        if has(&["截图", "screenshot"])
            && has(&[
                "提供", "给我", "展示", "附上", "发我", "show ", "attach ", "send ", "provide ",
            ])
        {
            add("preference", "提供截图供检查");
        }
        if has(&["用中文", "使用中文", "in chinese"])
            && has(&["回复", "回答", "说明", "reply ", "respond ", "answer "])
        {
            add("preference", "用中文回复");
        }
        if has(&[
            "先 review",
            "先review",
            "先审查",
            "review first",
            "review before",
        ]) && has(&["合并", "merge"])
        {
            add("procedural", "先审查变更，再合并");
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
        assert!(claims(text).is_empty(), "{text}");
    }
    for text in ["Please add a regression test", "请补充回归测试"] {
        assert_eq!(claims(text).len(), 1);
    }
}
