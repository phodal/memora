//! Resolve competing implementations using only the selected, verified page.
use super::{ContextExcerpt, stem, terms};
use std::{collections::HashSet, path::Path};

// The index keeps its original tokenization. Only split acronym boundaries
// when comparing source with prose (e.g. HTTPClient with “HTTP client”).
fn code_terms(text: &str) -> String {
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

struct Fields {
    path: String,
    name: String,
    body: String,
}

impl Fields {
    fn new(item: &ContextExcerpt) -> Self {
        let path = Path::new(&item.path).with_extension("");
        Self {
            path: terms(&path.to_string_lossy()),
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
        let tokens: Vec<_> = fields[index].body.split_whitespace().map(stem).collect();
        let pairs: HashSet<_> = tokens.windows(2).map(|w| (w[0], w[1])).collect();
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
        scores.push(label as f64 + if phrase { 0.5 } else { 0. });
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
