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
    pub focused: Option<String>,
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

// Runs are already split on non-Han code points. Each character accepted
// by han() occupies exactly three UTF-8 bytes.
fn longest_in<'a>(
    run: &'a str,
    dict: &HashMap<&str, &'static str>,
) -> Option<(&'a str, &'static str)> {
    (2..=8.min(run.len() / 3)).rev().find_map(|n| {
        let term = &run[..3 * n];
        dict.get(term).map(|&entry| (term, entry))
    })
}

// Generated from independent dictionary senses, without project or benchmark inputs.
static SOFTWARE: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
    include_str!("../data/software-terms.tsv")
        .lines()
        .filter_map(|s| s.split_once('\t'))
        .collect()
});

// A long question can introduce its only distinctive term in the last clause.
// Scan the entire request and deduplicate before applying the wire byte budget.
fn glosses(q: &str, dict: &HashMap<&str, &'static str>) -> Vec<&'static str> {
    let mut seen = std::collections::HashSet::new();
    let mut words = Vec::new();
    for mut run in q.split(|c| !han(c)) {
        while run.len() >= 6 {
            let Some((term, entry)) = longest_in(run, dict) else {
                run = &run[3..];
                continue;
            };
            words.extend(entry.split_whitespace().filter(|word| seen.insert(*word)));
            run = &run[term.len()..];
        }
    }
    words
}

/// Ordered alternatives for proximity queries. One source token can have
/// multiple senses. Keep their boundaries so synonyms never form a phrase.
pub(crate) fn ordered_terms(q: &str, translate: bool) -> (Vec<String>, Vec<Vec<String>>) {
    let mut repeated = Vec::new();
    let mut groups = Vec::new();
    let mut rest = q;
    while let Some(first) = rest.chars().next() {
        let n = rest.find(|c| han(c) != han(first)).unwrap_or(rest.len());
        let (mut run, tail) = rest.split_at(n);
        rest = tail;
        if !han(first) {
            let normalized = crate::search::terms(run);
            for word in crate::search::query_terms(&normalized) {
                repeated.push(word.to_owned());
                groups.push(vec![word.to_owned()]);
            }
        } else if translate {
            while run.len() >= 6 {
                let best = [longest_in(run, &FORWARD), longest_in(run, &SOFTWARE)]
                    .into_iter()
                    .flatten()
                    .max_by_key(|(term, _)| term.len());
                if let Some((term, entry)) = best {
                    // Preserve all senses for the frequency query. For adjacent
                    // pairs prefer the domain reading to avoid a Cartesian
                    // product of unrelated general dictionary meanings.
                    let mut seen = std::collections::HashSet::new();
                    for variants in [Some(entry), FORWARD.get(term).copied()]
                        .into_iter()
                        .flatten()
                    {
                        repeated.extend(
                            crate::search::query_terms(variants)
                                .filter(|w| seen.insert(*w))
                                .map(str::to_owned),
                        );
                    }
                    groups.push(
                        crate::search::query_terms(entry)
                            .map(str::to_owned)
                            .collect(),
                    );
                    run = &run[term.len()..];
                } else {
                    run = &run[3..];
                }
            }
        }
    }
    (repeated, groups)
}

fn domain_lookup(q: &str) -> Translation {
    finish(q, glosses(q, &SOFTWARE))
}

fn lookup(q: &str) -> Translation {
    if !q.chars().any(han) {
        return Translation::default();
    }
    let mut combined = glosses(q, &SOFTWARE);
    let domain = combined.len();
    let mut seen: std::collections::HashSet<_> = combined.iter().copied().collect();
    combined.extend(
        glosses(q, &FORWARD)
            .into_iter()
            .filter(|word| seen.insert(*word)),
    );
    let mut full = finish(q, combined);
    if domain > 0 && full.branch.is_some() {
        let focused = domain_lookup(q).branch;
        if focused != full.branch {
            full.focused = focused;
        }
    }
    full
}

fn finish(q: &str, words: Vec<&str>) -> Translation {
    let mut extra = String::new();
    for word in words {
        if q.len() + extra.len() + word.len() + 1 + usize::from(!extra.is_empty()) > 4096 {
            break;
        }
        if !extra.is_empty() {
            extra.push(' ');
        }
        extra.push_str(word);
    }
    if extra.is_empty() {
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
        focused: None,
        extra,
    }
}

/// Short descriptions often omit the adjectival particle. Use related forms
/// only as local hypotheses, never as new search terms or file votes.
pub(crate) fn local_forms(q: &str) -> std::collections::BTreeSet<&'static str> {
    let mut forms = std::collections::BTreeSet::new();
    if q.len() > 108
        || !q.chars().any(han)
        || q.chars()
            .any(|c| c.is_ascii_alphanumeric() || matches!(c, '\n' | '`' | '/' | '_'))
        || std::env::var("MEMORA_CODE_DICTIONARY").as_deref() == Ok("0")
    {
        return forms;
    }
    for mut run in q.split(|c| !han(c)) {
        while run.len() >= 6 && forms.len() < 24 {
            let Some((term, entry)) = longest_in(run, &FORWARD) else {
                run = &run[3..];
                continue;
            };
            let adjective = format!("{term}的");
            for senses in std::iter::once(entry).chain(FORWARD.get(adjective.as_str()).copied()) {
                for word in senses.split_whitespace().take(2) {
                    if forms.len() < 24
                        && word.len() >= 4
                        && word.bytes().all(|c| c.is_ascii_lowercase())
                    {
                        forms.insert(word);
                    }
                }
            }
            run = &run[term.len()..];
        }
    }
    forms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_local_forms_stay_out_of_the_upstream_query() {
        let q = "共享文件";
        let forms = local_forms(q);
        if std::env::var("MEMORA_CODE_DICTIONARY").as_deref() != Ok("0") {
            assert!(forms.contains("shared") && forms.contains("share"));
        }
        assert!(!lookup(q).prompt(q).contains("shared"));
        for skip in [
            "Client 共享",
            "共享/缓存",
            "共享\n目录",
            "shared",
            &"共享".repeat(19),
        ] {
            assert!(local_forms(skip).is_empty());
        }
    }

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
    fn late_distinct_terms_survive_long_questions() {
        let q = "文件，缓存，网络，目录，登录，数据，处理，操作，用户，检查，控制，连接，启动，失败，错误，参数，服务，消息，系统，日志，设置，更新，配置，路径，线程，内存，下载，重启";
        let translation = lookup(q);
        let branch = translation.branch.unwrap();
        assert!(branch.split_whitespace().count() > 24);
        assert!(branch.split_whitespace().any(|w| w == "restart"));
        let (_, groups) = ordered_terms("loadCache 重启 loadCache", true);
        assert_eq!(groups[0], ["load"]);
        assert_eq!(groups.last().unwrap(), &["cache"]);
        assert!(groups.iter().any(|g| g.iter().any(|w| w == "restart")));
    }

    #[test]
    fn software_phrases_fill_missing_code_terms() {
        let t = lookup("服务重启后有批次停在等待执行");
        let prompt = t.prompt("服务重启后有批次停在等待执行");
        for word in ["restart", "batch", "wait", "execute", "service"] {
            assert!(prompt.split_whitespace().any(|term| term == word), "{word}");
        }
    }

    #[test]
    fn software_aliases_are_reserved_before_general_glosses() {
        let query = "请检查系统在多种异常情况下服务重启后有批次停在等待执行";
        let branch = lookup(query).branch.unwrap();
        for word in ["restart", "batch", "wait", "execute", "service"] {
            assert!(branch.split_whitespace().any(|term| term == word), "{word}");
        }
    }

    #[test]
    fn software_aliases_do_not_affect_latin_queries() {
        assert!(lookup("restart service").branch.is_none());
    }

    #[test]
    fn software_glosses_are_bounded_and_do_not_invent_action_names() {
        let q = "图标设置为 DELETE，重启重启后重试回调";
        let translation = domain_lookup(q);
        let branch = translation.branch.unwrap();
        let words: Vec<_> = branch.split_whitespace().collect();
        assert!(words.contains(&"DELETE") && words.contains(&"icon"));
        assert!(words.contains(&"callback") && words.contains(&"retry"));
        assert!(!words.contains(&"edit"));
        assert_eq!(words.iter().filter(|&&w| w == "restart").count(), 1);
        let q = include_str!("../data/software-terms.tsv");
        assert!(domain_lookup(q).branch.is_none());
    }
}
