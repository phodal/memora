//! Query-aware augmentation for tasks and test queries. Search verified lines for rare query identifiers,
//! paired field reads/writes and tests near concrete literals.
use super::*;

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|s| s.len() >= 3 && s.len() <= 96)
}

fn stem(word: &str) -> &str {
    if word.len() > 4 && !word.ends_with("ss") {
        word.strip_suffix('s').unwrap_or(word)
    } else {
        word
    }
}

pub(super) fn test_intent(lower: &str) -> bool {
    supplement::wants_tests(lower) || lower.contains("assert")
}

pub(super) fn query_terms(lower: &str) -> HashSet<&str> {
    words(lower)
        .map(stem)
        .filter(|s| {
            !matches!(
                *s,
                "the"
                    | "for"
                    | "give"
                    | "then"
                    | "and"
                    | "what"
                    | "are"
                    | "why"
                    | "with"
                    | "where"
                    | "which"
                    | "does"
                    | "when"
                    | "how"
                    | "from"
                    | "each"
                    | "its"
                    | "this"
                    | "that"
            )
        })
        .collect::<HashSet<_>>()
}

impl Plan {
    pub(super) fn search_scale(&self) -> f32 {
        self.items
            .iter()
            .filter(|e| e.origin == Origin::Search)
            .map(|e| e.score)
            .fold(0f32, f32::max)
    }

    pub(super) fn focus(&mut self, q: &str, cache: &Layouts) {
        let lower = q.to_ascii_lowercase();
        let terms = query_terms(&lower);
        let tests = test_intent(&lower);
        let literals = lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || "_./-*".contains(c)))
            .filter(|t| t.len() >= 4 && t.contains('.') && !t.ends_with('.'))
            .collect::<Vec<_>>();
        if tests {
            self.test_pairs(&lower, &literals, |name| terms.contains(stem(name)));
        }
        if !terms.is_empty() {
            self.flows(cache, |word| {
                word.split('_').filter(|s| terms.contains(stem(s))).count()
                    + usize::from(terms.contains(stem(word)))
            });
        }
        self.focus_blocks(cache, q);
    }
}
