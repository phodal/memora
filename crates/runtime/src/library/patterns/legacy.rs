//! Read-only v1 compatibility. Only reproduce fingerprints of pinned
//! approvals made before verbatim discovery. Never used to find new leads.
pub(super) fn canonicalize(sentence: &str, mut add: impl FnMut(&'static str, &'static str)) {
    let has = |terms: &[&str]| terms.iter().any(|term| sentence.contains(term));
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
