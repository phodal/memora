//! Generic, offline lexical expansion. See scripts/build_code_dictionary.py.
use crate::search::han;
use std::{collections::HashMap, sync::LazyLock};

pub(crate) const DATA: &[u8] = include_bytes!("../data/zh-en.tsv.zst");

static TEXT: LazyLock<String> = LazyLock::new(|| {
    String::from_utf8(zstd::stream::decode_all(DATA).expect("embedded dictionary"))
        .expect("UTF-8 dictionary")
});

static FORWARD: LazyLock<HashMap<&str, &str>> =
    LazyLock::new(|| TEXT.lines().filter_map(|s| s.split_once('\t')).collect());

static REVERSE: LazyLock<HashMap<&str, Vec<&str>>> = LazyLock::new(|| {
    let mut index = HashMap::<_, Vec<_>>::new();
    for line in TEXT.lines() {
        let mut parts = line.split('\t');
        let zh = parts.next().unwrap();
        for en in parts {
            index.entry(en).or_default().push(zh);
        }
    }
    index
});

pub(crate) fn senses(word: &str) -> impl Iterator<Item = &'static str> {
    REVERSE.get(word).into_iter().flatten().copied().take(8)
}

#[derive(Default)]
pub(crate) struct Translation {
    pub branch: Option<String>,
    extra: String,
}

impl Translation {
    pub fn prompt(&self, q: &str) -> String {
        if self.extra.is_empty() {
            q.to_owned()
        } else {
            format!("{q} {}", self.extra)
        }
    }
}

pub(crate) fn translate(q: &str, dense: bool) -> Translation {
    match std::env::var("MEMORA_CODE_DICTIONARY").as_deref() {
        Ok("0") => Translation::default(),
        Ok("1") => lookup(q),
        _ if dense => domain_lookup(q),
        _ => lookup(q),
    }
}

// The embedded dictionary is intentionally general-purpose. Keep a small set
// of software-domain phrases here so common Chinese issue wording reaches the
// same identifiers used by source code.
fn domain_aliases(q: &str) -> impl Iterator<Item = &'static str> {
    [
        ("重启", &["restart", "restarted", "reboot", "reload"][..]),
        ("批次", &["batch", "batches", "job", "jobs"][..]),
        (
            "等待执行",
            &["pending", "waiting", "queued", "dispatch", "execute"][..],
        ),
        ("等待", &["pending", "waiting", "queued"][..]),
        ("执行", &["execute", "execution", "run", "dispatch"][..]),
        ("服务", &["service", "server"][..]),
        ("弹出栈", &["stack", "pop", "push", "length"][..]),
        ("栈", &["stack", "push", "pop", "length"][..]),
        ("长度增加", &["length", "size", "increase", "grow"][..]),
        ("取值范围", &["range", "bound", "clamp", "limit"][..]),
        ("限制", &["limit", "bound", "maximum", "minimum"][..]),
        ("动画", &["animation", "animate", "transition"][..]),
        ("渐变", &["gradient", "transition", "fade"][..]),
        ("颜色", &["color", "colour"][..]),
        ("曲线", &["curve", "path", "arc"][..]),
        ("弯道", &["bend", "curve", "arc", "length"][..]),
        ("悬浮", &["hover", "mouseover", "pointer"][..]),
        ("排序选项", &["sort", "sorting", "option"][..]),
        ("层级深度", &["hierarchy", "depth", "nested"][..]),
        ("图标设置为", &["icon", "set", "edit"][..]),
        ("图标", &["icon"][..]),
        ("改变", &["change", "update", "assign", "mutate"][..]),
        ("错误处理", &["error", "handling", "failure"][..]),
        ("响应状态码", &["response", "status", "code"][..]),
        ("成功状态", &["success", "ok", "status"][..]),
        ("峰值", &["peak"][..]),
        ("清除", &["clear", "clearance"][..]),
        ("队列", &["queue", "queued", "enqueue", "dequeue"][..]),
        ("排队", &["queue", "queued", "pending"][..]),
        ("重试", &["retry", "retries", "backoff"][..]),
        ("回滚", &["rollback", "revert", "undo"][..]),
        ("任务", &["task", "job", "work"][..]),
        ("状态", &["state", "status"][..]),
        ("失败", &["fail", "failed", "error"][..]),
        ("完成", &["complete", "completed", "done"][..]),
        ("依赖", &["dependency", "import", "require"][..]),
        ("调用", &["call", "invoke", "dispatch"][..]),
    ]
    .into_iter()
    .filter(|(phrase, _)| q.contains(phrase))
    .flat_map(|(_, aliases)| aliases.iter().copied())
}

fn domain_lookup(q: &str) -> Translation {
    let words = domain_aliases(q).take(24).collect::<Vec<_>>();
    finish(q, words)
}

fn lookup(q: &str) -> Translation {
    if !q.chars().any(han) {
        return Translation::default();
    }
    // Reserve room for software-domain aliases before the general dictionary
    // fills the bounded expansion. Generic glosses are useful, but terms such
    // as restart, batch and pending usually identify the implementation more
    // precisely than a long list of everyday translations.
    let mut words = Vec::new();
    for word in domain_aliases(q) {
        if words.len() == 16 {
            break;
        }
        if !words.contains(&word) {
            words.push(word);
        }
    }
    for mut run in q.split(|c| !han(c)) {
        // All characters accepted by han() are three-byte UTF-8.
        while run.len() >= 6 && words.len() < 24 {
            let hit = (2..=8.min(run.len() / 3))
                .rev()
                .find_map(|n| FORWARD.get(&run[..3 * n]).map(|en| (n, en)));
            if let Some((n, en)) = hit {
                for word in en.split_whitespace() {
                    if words.len() < 24
                        && !words.contains(&word)
                        && !crate::search::query(word).is_empty()
                    {
                        words.push(word);
                    }
                }
                run = &run[3 * n..];
            } else {
                run = &run[3..];
            }
        }
    }
    for word in domain_aliases(q) {
        if words.len() == 24 {
            break;
        }
        if !words.contains(&word) {
            words.push(word);
        }
    }
    finish(q, words)
}

fn finish(q: &str, words: Vec<&str>) -> Translation {
    let extra = words.join(" ");
    if extra.is_empty() || q.len() + extra.len() + 1 > 4096 {
        return Translation::default();
    }
    let ascii = q
        .split(|c: char| !c.is_ascii())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let branch = format!("{ascii} {extra}").trim().to_owned();
    if memora_storage::sensitive(&branch) {
        return Translation::default();
    }
    Translation {
        branch: Some(branch),
        extra,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_query_is_preserved_and_translation_is_bounded() {
        let q = "给 SortKey::from_str 排序排序";
        let t = lookup(q);
        assert!(t.prompt(q).starts_with(q));
        let branch = t.branch.unwrap();
        assert!(branch.contains("SortKey::from_str"));
        assert_eq!(
            branch.split_whitespace().filter(|s| *s == "sort").count(),
            1
        );
        assert!(lookup("SortKey::from_str").branch.is_none());
        assert!(lookup("龘龘").branch.is_none());
        assert!(lookup(&"排序".repeat(682)).branch.is_none());
    }

    #[test]
    fn software_phrases_fill_missing_code_terms() {
        let t = lookup("服务重启后有批次停在等待执行");
        let prompt = t.prompt("服务重启后有批次停在等待执行");
        for word in ["restart", "batch", "pending", "execute", "service"] {
            assert!(prompt.split_whitespace().any(|term| term == word), "{word}");
        }
    }

    #[test]
    fn software_aliases_are_reserved_before_general_glosses() {
        let query = "请检查系统在多种异常情况下服务重启后有批次停在等待执行";
        let branch = lookup(query).branch.unwrap();
        for word in ["restart", "batch", "pending", "execute", "service"] {
            assert!(branch.split_whitespace().any(|term| term == word), "{word}");
        }
    }

    #[test]
    fn software_aliases_do_not_affect_latin_queries() {
        assert!(lookup("restart service").branch.is_none());
    }

    #[test]
    fn dense_translation_keeps_only_software_domain_aliases() {
        let t = translate("服务重启后有批次停在等待执行", true);
        let prompt = t.prompt("服务重启后有批次停在等待执行");
        assert!(prompt.contains("restart"));
        assert!(prompt.contains("batch"));
        assert!(prompt.contains("pending"));
    }

    #[test]
    fn queue_and_retry_phrases_reach_common_identifiers() {
        let prompt = translate("任务排队后重试失败", true).prompt("任务排队后重试失败");
        for word in ["task", "queue", "retry", "failed"] {
            assert!(prompt.split_whitespace().any(|term| term == word), "{word}");
        }
    }

    #[test]
    fn ui_and_constraint_phrases_reach_code_terms() {
        let cases = [
            ("什么地方会导致弹出栈的长度增加", ["stack", "pop", "length"]),
            ("哪里实现了取值范围的限制", ["range", "clamp", "limit"]),
            ("页面出现渐变的颜色动画", ["gradient", "color", "animation"]),
            ("鼠标悬浮在排序选项上", ["hover", "sort", "option"]),
            ("检查层级深度是否超过限制", ["hierarchy", "depth", "limit"]),
            ("工具图标设置为 EDIT", ["icon", "set", "edit"]),
            (
                "响应状态码不是成功时的错误处理",
                ["response", "status", "error"],
            ),
        ];
        for (query, expected) in cases {
            let prompt = translate(query, true).prompt(query);
            for word in expected {
                assert!(
                    prompt.split_whitespace().any(|term| term == word),
                    "{query}: {word}"
                );
            }
        }
        let color = translate("颜色", true).prompt("颜色");
        assert!(!color.split_whitespace().any(|term| term == "ink"));
    }
}
