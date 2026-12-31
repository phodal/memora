//! Compare query concepts with verified function and excerpt evidence.
use super::{ContextExcerpt, Location, stem, terms};
use std::{collections::HashSet, path::Path};

pub(super) const PHRASE_VOTE: f64 = 0.5;

// The index keeps its original tokenization. Only split acronym boundaries
// when comparing source with prose (e.g. HTTPClient with “HTTP client”).
pub(super) fn code_terms(text: &str) -> String {
    let mut split = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut upper = false;
    while let Some(c) = chars.next() {
        if upper && c.is_ascii_uppercase() && chars.peek().is_some_and(char::is_ascii_lowercase) {
            split.push(' ');
        }
        upper = c.is_ascii_uppercase();
        split.push(c);
    }
    terms(&split)
}

// Preserve explicit calls through tokenization. Compare whole identifiers,
// so a request for load() cannot vote for overload() or for a prose mention.
fn calls(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices("()").filter_map(|(i, _)| {
        let name = text[..i]
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()?;
        (!name.is_empty()).then_some(name)
    })
}

fn path_terms(path: &str) -> String {
    terms(&Path::new(path).with_extension("").to_string_lossy())
}

fn adjacent(text: &str) -> HashSet<(&str, &str)> {
    let tokens = text.split_whitespace().map(stem);
    tokens.clone().zip(tokens.skip(1)).collect()
}

fn has_concept(text: &str, group: &[String]) -> bool {
    text.split_whitespace()
        .any(|w| group.iter().any(|g| stem(g) == stem(w)))
}

// This is the same path + qualified name vote used by support() after
// excerpt allocation. It can protect an incumbent, never promote a receiver.
pub(super) fn names_topic(loc: &Location, groups: &[Vec<String>]) -> bool {
    groups.first().is_some_and(|topic| {
        has_concept(&path_terms(&loc.path), topic) && has_concept(&terms(&loc.name), topic)
    })
}

// An operation must occur in the function name. Look for its neighboring
// concept in the path or a phrase in this very function. A challenger needs
// evidence that isn't already explained by a file on the original page.
pub(super) fn corroborated(
    loc: &Location,
    covered: &[String],
    snippet: &str,
    groups: &[Vec<String>],
) -> bool {
    // A shared receiver is not evidence for a particular operation.
    let name = code_terms(loc.name.rsplit("::").next().unwrap_or_default());
    let path = path_terms(&loc.path);
    let body = std::cell::LazyCell::new(|| code_terms(snippet));
    let pairs = std::cell::LazyCell::new(|| adjacent(&body));
    groups.windows(2).any(|pair| {
        let (a, b) = (&pair[0], &pair[1]);
        let (left, right) = (has_concept(&name, a), has_concept(&name, b));
        if !(left || right)
            || a.iter().any(|l| b.iter().any(|r| stem(l) == stem(r)))
            || covered
                .iter()
                .any(|label| has_concept(label, a) && has_concept(label, b))
        {
            return false;
        }
        (left && has_concept(&path, b))
            || (right && has_concept(&path, a))
            || a.iter().any(|l| {
                b.iter().any(|r| {
                    let (l, r) = (stem(l), stem(r));
                    pairs.contains(&(l, r)) || pairs.contains(&(r, l))
                })
            })
    })
}

struct Fields {
    path: String,
    name: String,
    body: String,
}

impl Fields {
    fn new(item: &ContextExcerpt) -> Self {
        Self {
            path: path_terms(&item.path),
            name: terms(&item.name),
            body: code_terms(&item.snippet),
        }
    }
}

struct Matches {
    path: Vec<bool>,
    name: Vec<bool>,
    body: Vec<bool>,
}

impl Matches {
    fn label(&self, i: usize) -> bool {
        self.path[i] || self.name[i]
    }
}

// Each source concept may have several translations. Count it once per field,
// and don't let two spellings of the same concept corroborate each other.
pub(super) fn support(page: &[ContextExcerpt], groups: &[Vec<String>], task: &str) -> Vec<f64> {
    let requested: HashSet<_> = calls(task).collect();
    let concepts: Vec<HashSet<_>> = groups
        .iter()
        .map(|g| g.iter().map(|w| stem(w)).collect())
        .collect();
    let fields: Vec<_> = page.iter().map(Fields::new).collect();
    let matches = |text: &str| {
        let words: HashSet<_> = text.split_whitespace().map(stem).collect();
        concepts
            .iter()
            .map(|g| !words.is_disjoint(g))
            .collect::<Vec<_>>()
    };
    let files: Vec<_> = fields
        .iter()
        .map(|f| Matches {
            path: matches(&f.path),
            name: matches(&f.name),
            body: matches(&f.body),
        })
        .collect();
    let labels: Vec<_> = (0..groups.len())
        .map(|i| files.iter().filter(|f| f.label(i)).count())
        .collect();
    let bodies: Vec<_> = (0..groups.len())
        .map(|i| files.iter().filter(|f| f.body[i]).count())
        .collect();
    let leaf = |item: &ContextExcerpt| {
        item.name
            .rsplit("::")
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase()
    };
    let names: Vec<_> = page.iter().map(leaf).collect();
    let mut scores = Vec::new();
    for (index, file) in files.iter().enumerate() {
        // A module clue can disambiguate the same operation in different clients.
        // A shared directory cannot distinguish two implementations.
        let module = !names[index].is_empty()
            && names.iter().enumerate().any(|(i, n)| {
                i != index
                    && n == &names[index]
                    && file
                        .path
                        .iter()
                        .zip(&files[i].path)
                        .any(|(here, there)| *here && !there)
            });
        let topic = file.path.first() == Some(&true) && file.name[0];
        let mut label = usize::from(topic || module);
        let pairs = adjacent(&fields[index].body);
        let mut phrase = !requested.is_empty()
            && calls(&page[index].snippet).any(|name| requested.contains(name));
        for (i, pair) in concepts.windows(2).enumerate() {
            let j = i + 1;
            if !pair[0].is_disjoint(&pair[1]) {
                continue;
            }
            // A distinctive code phrase can be written in either order, e.g.
            // a verb and object in prose versus a type and method in code.
            if file.body[i] && file.body[j] && bodies[i].min(bodies[j]) == 1 {
                phrase |= pair[0].iter().any(|&l| {
                    pair[1]
                        .iter()
                        .any(|&r| pairs.contains(&(l, r)) || pairs.contains(&(r, l)))
                });
            }
            if labels[i].min(labels[j]) != 1 || labels[i].max(labels[j]) == page.len() {
                continue;
            }
            let cross = file.path[i] && file.name[j] || file.path[j] && file.name[i];
            let exact =
                file.name[i] && file.name[j] && fields[index].name.split_whitespace().count() == 2;
            if cross || exact {
                // Independent, unique module and operation clues are worth
                // one vote each. Echoing a module in the name adds no vote.
                let independent =
                    cross && labels[i] == 1 && labels[j] == 1 && !(file.name[i] && file.name[j]);
                label = label.max(1 + usize::from(independent));
            }
        }
        scores.push(label as f64 + if phrase { PHRASE_VOTE } else { 0. });
    }
    scores
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, name: &str, snippet: &str) -> ContextExcerpt {
        ContextExcerpt {
            path: path.into(),
            name: name.into(),
            snippet: snippet.into(),
            start: 1,
            end: 1,
            rank: 1,
            omitted_ranges: vec![],
        }
    }

    #[test]
    fn module_evidence_follows_the_path_when_implementations_swap() {
        let mut page = [
            item("remote/lib.rs", "View::draw", ""),
            item("local/lib.rs", "draw", ""),
        ];
        let groups = vec![vec!["local".into()], vec!["panel".into()]];
        assert_eq!(support(&page, &groups, ""), [0., 1.]);
        page.swap(0, 1);
        assert_eq!(support(&page, &groups, ""), [1., 0.]);
        assert_eq!(support(&page, &[], ""), [0., 0.]);
        page[1].path = "local/other.rs".into();
        assert_eq!(support(&page, &groups, ""), [0., 0.]);
    }

    #[test]
    fn adjacent_concepts_cross_fields_but_synonyms_never_corroborate() {
        let page = [
            item(
                "queue/lib.rs",
                "Service::flush",
                "flushQueue(); flushQueue();",
            ),
            item("other.rs", "run", ""),
        ];
        let group = vec!["queue".into(), "flush".into()];
        assert_eq!(support(&page, &[group.clone(), group], ""), [1., 0.]);
        assert_eq!(
            support(&page, &[vec!["queue".into()], vec!["flush".into()]], ""),
            [2.5, 0.]
        );
    }

    #[test]
    fn a_boundary_challenge_requires_two_independent_concepts() {
        let mut loc =
            super::super::literal::line_hit("queue.rs", "drain", 1, String::new()).location;
        let groups = [vec!["queue".into()], vec!["drain".into()]];
        assert!(corroborated(&loc, &[], "", &groups));
        let alternatives = vec!["queue".into(), "drain".into()];
        assert!(!corroborated(
            &loc,
            &[],
            "drainQueue()",
            &[alternatives.clone(), alternatives]
        ));
        loc.name = "Queue::start".into();
        assert!(!corroborated(&loc, &[], "drainQueue()", &groups));
    }

    #[test]
    fn exact_calls_and_acronym_phrases_are_bounded_source_evidence() {
        let page = [
            item("a.rs", "run", "overload(); load;"),
            item("b.rs", "save", "load(); load(); HTTPClient"),
        ];
        let groups = [vec!["http".into()], vec!["client".into()]];
        assert_eq!(support(&page, &[], "`load()`"), [0., 0.5]);
        assert_eq!(support(&page, &groups, ""), [0., 0.5]);
        assert_eq!(support(&page, &groups, "load()"), [0., 0.5]);
    }

    #[test]
    fn chinese_concepts_support_a_reversed_qualified_name() {
        let page = [item("a.rs", "Files::read", ""), item("b.rs", "scan", "")];
        let (_, groups) = crate::dictionary::ordered_terms("读取文件", true);
        assert_eq!(support(&page, &groups, ""), [1., 0.]);
        let (_, disabled) = crate::dictionary::ordered_terms("读取文件", false);
        assert_eq!(support(&page, &disabled, ""), [0., 0.]);
    }
}
