//! Extract the noun phrase governed by a keep/replace directive. File names,
//! task descriptions and exception clauses are context, not the object.
use memora_memory::retrieval::terms;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Keep,
    Replace,
}

pub(super) struct Directive {
    pub action: Action,
    pub target: String,
    context: String,
}

impl Directive {
    pub fn parse(text: &str) -> Option<Self> {
        english(text).or_else(|| chinese(text))
    }

    /// A short reference can prompt human review, never an unconditional
    /// conflict. Require a common topic or substantive task language.
    pub fn shorthand(&self, other: &Self, same_topic: bool) -> bool {
        let (short, long) = if self.target.len() < other.target.len() {
            (self, other)
        } else {
            (other, self)
        };
        let Some(prefix) = long.target.strip_suffix(&short.target) else {
            return false;
        };
        if prefix.is_empty() || (short.target.is_ascii() && !prefix.ends_with(' ')) {
            return false;
        }
        if same_topic {
            return true;
        }
        let context_terms = |s: &str| {
            let context = s
                .split_whitespace()
                .filter(|w| !w.trim_end_matches('.').contains(['/', '.']))
                .collect::<Vec<_>>()
                .join(" ");
            terms(&context)
        };
        let left = context_terms(&self.context);
        let right = context_terms(&other.context);
        left.intersection(&right).take(2).count() == 2
    }
}

fn english(text: &str) -> Option<Directive> {
    use Action::*;
    let mut words = text.split_whitespace();
    let mut before = Vec::new();
    while let Some(token) = words.next() {
        let verb = token.trim_matches(|ch: char| !ch.is_alphanumeric());
        let action = match verb {
            "preserve" | "retain" | "reuse" | "keep" => Some(Keep),
            "replace" | "regenerate" | "rotate" | "renew" => Some(Replace),
            "use" | "generate" | "create" | "issue" | "assign" | "mint" | "allocate" => None,
            _ => {
                before.push(token);
                continue;
            }
        };
        let mut target = Vec::new();
        let mut direction = action;
        let mut rest = words.clone();
        for word in rest.by_ref() {
            if target.is_empty() {
                match word {
                    "a" | "an" | "the" | "its" | "our" | "that" | "brand" => continue,
                    "new" | "fresh" | "different" | "brand-new" => {
                        direction.get_or_insert(Replace);
                        continue;
                    }
                    "same" | "current" | "existing" | "previous" | "original" | "old" => {
                        direction.get_or_insert(Keep);
                        continue;
                    }
                    _ => {}
                }
            }
            if direction.is_none() {
                break;
            }
            if matches!(
                word,
                "in" | "at"
                    | "on"
                    | "to"
                    | "by"
                    | "during"
                    | "with"
                    | "from"
                    | "for"
                    | "across"
                    | "when"
                    | "unless"
                    | "if"
                    | "except"
                    | "only"
                    | "and"
                    | "before"
                    | "after"
                    | "instead"
                    | "per"
                    | "each"
                    | "every"
                    | "but"
                    | "unchanged"
                    | "intact"
            ) {
                break;
            }
            let part = word.trim_matches(|c: char| !c.is_alphanumeric());
            if part.is_empty() {
                break;
            }
            target.push(part);
            if word.ends_with(['.', ',', ';', ':', '!', '?']) {
                break;
            }
        }
        if let Some(action) = direction
            && !target.is_empty()
        {
            before.extend(rest);
            return Some(Directive {
                action,
                target: target.join(" ").replace(['-', '_'], " "),
                context: before.join(" "),
            });
        }
        before.push(token);
    }
    None
}

fn chinese(text: &str) -> Option<Directive> {
    use Action::*;
    const VERBS: &[(&str, Option<Action>)] = &[
        ("保留", Some(Keep)),
        ("沿用", Some(Keep)),
        ("复用", Some(Keep)),
        ("保持", Some(Keep)),
        ("重新生成", Some(Replace)),
        ("更换", Some(Replace)),
        ("替换", Some(Replace)),
        ("换用", Some(Replace)),
        ("改用", Some(Replace)),
        ("继续使用", Some(Keep)),
        ("使用", None),
        ("生成", None),
        ("创建", None),
        ("分配", None),
        ("采用", None),
        ("签发", None),
    ];
    let (start, direction, tail) = VERBS
        .iter()
        .flat_map(|&(verb, action)| {
            text.match_indices(verb).filter_map(move |(start, _)| {
                let tail = text[start + verb.len()..].trim_start();
                let tail = tail.strip_prefix("一个").unwrap_or(tail);
                let (direction, tail) = chinese_modifier(tail, action)?;
                Some((start, direction, tail))
            })
        })
        .min_by_key(|entry| entry.0)?;
    let end = [
        "，", "。", "；", ",", ".", ";", "如果", "除非", "仅当", "只有", "否则", "并且", "但",
        "用于", "不变",
    ]
    .iter()
    .filter_map(|s| tail.find(s))
    .min()
    .unwrap_or(tail.len());
    let target = tail[..end].trim_matches(|c: char| !c.is_alphanumeric());
    if target.is_empty() {
        return None;
    }
    Some(Directive {
        action: direction,
        target: target.to_owned(),
        context: format!("{} {}", &text[..start], &tail[end..]),
    })
}

fn chinese_modifier(tail: &str, direction: Option<Action>) -> Option<(Action, &str)> {
    use Action::*;
    for (modifier, action) in [
        ("全新", Replace),
        ("不同", Replace),
        ("新", Replace),
        ("原有", Keep),
        ("原始", Keep),
        ("原来", Keep),
        ("现有", Keep),
        ("同一", Keep),
        ("相同", Keep),
        ("原", Keep),
        ("旧", Keep),
    ] {
        if let Some(rest) = tail.strip_prefix(modifier) {
            return Some((
                direction.unwrap_or(action),
                rest.strip_prefix('的').unwrap_or(rest).trim_start(),
            ));
        }
    }
    Some((direction?, tail))
}
