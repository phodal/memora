//! Soft priors for implementation searches. Never remove files from the index:
//! a generated client, example or declaration can itself be the requested code.
use super::{Intent, terms};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::LazyLock,
};

struct Role {
    label: &'static str,
    directories: Vec<&'static str>,
    suffixes: Vec<&'static str>,
}

static ROLES: LazyLock<Vec<Role>> = LazyLock::new(|| {
    include_str!("../../data/source-roles.tsv")
        .lines()
        .map(|line| {
            let mut fields = line.split('\t');
            let label = fields.next().unwrap();
            let (dirs, suffixes): (Vec<_>, Vec<_>) = fields.partition(|p| p.ends_with('/'));
            Role {
                label,
                directories: dirs.into_iter().map(|d| d.trim_end_matches('/')).collect(),
                suffixes,
            }
        })
        .collect()
});

impl Role {
    fn matches(&self, path: &str) -> bool {
        path.rsplit_once('/')
            .is_some_and(|(dir, _)| dir.split('/').any(|part| self.directories.contains(&part)))
            || self.suffixes.iter().any(|suffix| path.ends_with(suffix))
    }
}

#[derive(Default)]
pub(super) struct SourcePreference {
    // A true value denotes a direct request, false a supporting mention.
    pub(super) files: BTreeMap<String, bool>,
    roles: BTreeSet<&'static str>,
    tests: bool,
    pub(super) excluded_test_terms: Vec<String>,
    topic: Option<String>,
}

pub(super) fn test_path(path: &str) -> bool {
    path.split(['/', '.', '_', '-'])
        .any(|part| matches!(part, "test" | "tests" | "spec"))
}

impl SourcePreference {
    pub(super) fn new(task: &str) -> Self {
        super::intent::Query::parse(task).source
    }

    pub(super) fn observe(&mut self, tag: &'static str) {
        if ROLES.iter().any(|role| role.label == tag) {
            self.roles.insert(tag);
        }
    }

    pub(super) fn finish(&mut self, task: &str, intent: Intent) {
        self.tests = intent.has(Intent::TESTS);
        let first = task.lines().next().unwrap_or_default().trim();
        self.topic = first
            .strip_prefix('[')
            .and_then(|s| s.split_once(']'))
            .or_else(|| first.split_once(':'))
            .map(|(label, _)| label.trim())
            // A single unstructured word may be an issue category. A
            // component name supplies its own boundaries (case or separators).
            .filter(|label| {
                label
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-'))
                    && terms(label).split_whitespace().nth(1).is_some()
            })
            .map(|label| label.replace([' ', '_', '-'], "").to_ascii_lowercase());
    }

    /// An exact heading can identify a file even with anonymous exports.
    pub(super) fn matches_heading(&self, path: &str) -> bool {
        let Some(topic) = &self.topic else {
            return false;
        };
        Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| stem.replace(['_', '-'], "").eq_ignore_ascii_case(topic))
    }

    pub(super) fn deprioritize(&self, path: &str) -> bool {
        self.files.get(path) != Some(&true)
            && !self.roles.contains("artifact")
            && ROLES
                .iter()
                .any(|role| role.label == "artifact" && role.matches(path))
    }

    pub(super) fn excluded_test_path(&self, path: &str) -> bool {
        self.files.get(path) != Some(&true)
            && self.excluded_test_terms.iter().any(|modifier| {
                path.split(|c: char| !c.is_alphanumeric())
                    .filter(|w| !w.is_empty())
                    .any(|w| {
                        modifier
                            .split_whitespace()
                            .any(|m| m.eq_ignore_ascii_case(w))
                            || (modifier.chars().any(super::han)
                                && crate::dictionary::senses(&w.to_ascii_lowercase())
                                    .any(|sense| modifier.ends_with(sense)))
                    })
            })
    }

    /// A test marker and a test path describe the same role. Never
    /// accumulate separate penalties for these correlated signals.
    pub(super) fn preferred(&self, path: &str, is_test: bool) -> bool {
        self.preferred_with_tests(path, is_test, self.tests)
    }

    /// Test-passage retrieval is gated on explicit test scope, even when the
    /// final intent of an anchored question is implementation.
    pub(super) fn preferred_with_tests(&self, path: &str, is_test: bool, tests: bool) -> bool {
        if self.files.get(path) == Some(&true) {
            return true;
        }
        let directory = |choices: &[&str]| path.split('/').any(|p| choices.contains(&p));
        !(ROLES
            .iter()
            .any(|role| !self.roles.contains(role.label) && role.matches(path))
            || (!tests || self.excluded_test_path(path))
                && (is_test
                    || test_path(path)
                    || directory(&["__snapshots__", "fixtures", "testdata"])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_evidence_is_local_to_the_exact_file() {
        let q = SourcePreference::new("查看 `dist/app.js` 和 src/api.d.ts");
        assert!(q.preferred("src/api.d.ts", false));
        assert!(!q.preferred("src/other.d.ts", false));
        assert!(!q.deprioritize("dist/app.js"));
        assert!(q.deprioritize("dist/other.js"));
        for task in [
            "not dist/app.js",
            "other/dist/app.js",
            "dist/app.jsx",
            "查看 [链接](dist/app.js)",
            "check\n\n> dist/app.js",
        ] {
            assert!(
                SourcePreference::new(task).deprioritize("dist/app.js"),
                "{task}"
            );
        }
    }

    #[test]
    fn path_evidence_ignores_quoted_and_negative_roles() {
        for (task, path) in [
            ("check [api](src/api.d.ts)", "src/api.d.ts"),
            ("show code\n\n```ts\n// api.d.ts\n```", "api.d.ts"),
            ("实现，不看文档", "docs/app.ts"),
            ("Show implementation without declarations", "api.d.ts"),
            ("Show source, not bundles", "dist/app.js"),
        ] {
            assert!(
                !SourcePreference::new(task).preferred(path, false),
                "{task}"
            );
        }
    }

    #[test]
    fn heading_evidence_requires_a_whole_name() {
        let q = SourcePreference::new("[DateRange] delimiters appear twice");
        assert!(q.matches_heading("DateRange/DateRange.tsx"));
        assert!(q.matches_heading("DateRange.rs"));
        for path in [
            "src/useDateRange.ts",
            "src/useDateRange.py",
            "loadDateRange.js",
            "DateRangeDemo.tsx",
        ] {
            assert!(!q.matches_heading(path));
        }
        for label in ["Bug", "Description", "Unexpected", "unclassified"] {
            assert!(
                !SourcePreference::new(&format!("[{label}] DateRange"))
                    .matches_heading(&format!("{label}.ts"))
            );
        }
        for label in ["aB", "a_b", "a-b", "a b"] {
            assert!(SourcePreference::new(&format!("[{label}] note")).matches_heading("ab.ts"));
        }
    }

    #[test]
    fn production_default_is_reversible_and_matches_complete_segments() {
        let source = SourcePreference::new("where is folding handled?");
        assert!(source.preferred("src/distribution/contest.ts", false));
        for (path, query) in [
            ("web/dist/app.js", "find the minified bundle"),
            ("gen/app.min.js", "打包产物在哪里"),
            ("ui/menu.d.cts", "find the type declaration"),
            ("ui/menu.spec.ts", "which test exercises the menu"),
            ("docs/app.ts", "文档中的用法"),
        ] {
            assert!(!source.preferred(path, false));
            assert!(SourcePreference::new(query).preferred(path, false));
        }
    }

    #[test]
    fn roles_follow_the_request_and_preserve_headers() {
        let source = SourcePreference::new("find the request handler");
        for path in [
            "dist/app.mjs",
            "web/app.min.js",
            "api.d.cts",
            "docs/demo.tsx",
            "generated/api.rs",
        ] {
            assert!(!source.preferred(path, false));
        }
        for path in [
            "src/dist.rs",
            "distribution/app.js",
            "lib/api.h",
            "src/api.ts",
        ] {
            assert!(source.preferred(path, false));
        }
        let requested = SourcePreference::new("打包产物的类型声明和示例");
        for path in ["dist/app.js", "api.d.ts", "examples/main.rs"] {
            assert!(requested.preferred(path, false));
        }
    }
}
