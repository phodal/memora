//! Resolve competing definitions, using the declaration of the verified
//! symbol. Never infer a modifier from an occurrence in the method body.
use super::{Hit, Query, digest, read};
use std::{collections::HashMap, path::Path};

fn execution(text: &str) -> Option<bool> {
    let words = super::terms(text);
    let has = |root: &str| {
        words.split_whitespace().any(|w| {
            w == root
                || w.strip_prefix(root)
                    .is_some_and(|s| matches!(s, "hronous" | "hronously"))
        })
    };
    let mentions = |stem: &str| {
        text.chars().any(super::han) && crate::dictionary::senses(stem).any(|s| text.contains(s))
    };
    let asynchronous = has("async") || mentions("asynchronization");
    let synchronous = has("sync") || mentions("synchronous");
    (asynchronous != synchronous).then_some(asynchronous)
}

fn python_async(line: &str) -> Option<bool> {
    let mut words = line.split_whitespace();
    match words.next()? {
        "async" if words.next()? == "def" => Some(true),
        "def" => Some(false),
        _ => None,
    }
}

// Match a single cfg atom or its complement. Compound predicates cannot
// be resolved from one atom, and have to retain their retrieval order.
fn cfg_match(line: &str, prose: &str) -> Option<bool> {
    let attr: String = line.split_whitespace().collect();
    let pred = attr.strip_prefix("#[cfg(")?.strip_suffix(")]")?;
    let atom = pred.strip_prefix("not(").and_then(|s| s.strip_suffix(')'));
    let flag = atom.unwrap_or(pred);
    if !super::literal::identifier(flag) {
        return None;
    }
    let mut requested = None;
    for (i, _) in prose.match_indices(flag) {
        let before = &prose[..i];
        let after = &prose[i + flag.len()..];
        let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
        if before.ends_with(ident) || after.starts_with(ident) {
            continue;
        }
        let before = before.trim_end();
        let negated = before.ends_with('非')
            || before.ends_with("non-")
            || before
                .split_whitespace()
                .next_back()
                .is_some_and(|w| super::intent::token(w).1 == "neg");
        if requested.is_some_and(|n| n != negated) {
            return None;
        }
        requested = Some(negated);
    }
    requested.map(|negative| negative == atom.is_some())
}

impl Query<'_> {
    pub(super) fn excluded_name(&self, name: &str) -> bool {
        self.rejected.contains(name)
    }

    /// Return whether an explicit target takes precedence over file scoring.
    pub(super) fn resolve(
        &self,
        hits: &mut Vec<Hit>,
        root: &Path,
        checked: &HashMap<String, Option<String>>,
    ) -> anyhow::Result<bool> {
        hits.retain(|h| !self.excluded_name(&h.location.name));
        if self.anchor_end.is_some() || !self.source.files.is_empty() {
            return Ok(true);
        }
        if self.intent.implementation_only_or_general()
            && self.requested.len() == 1
            && let Some(i) = hits
                .iter()
                .position(|h| self.requested.contains(&h.location.name))
        {
            hits[..=i].rotate_right(1);
            return Ok(true);
        }

        let mut explicit = false;
        // A qualified target can be split by prose or CJK text. Require
        // both independent name components, a unique function, and no
        // stronger explicit route. Keep relation questions in graph order.
        if self.intent.implementation_only_or_general()
            && self.requested.is_empty()
            && hits.first().is_some_and(|h| {
                h.implementation_basis.is_none()
                    && h.references.is_empty()
                    && h.expanded_from.is_none()
            })
        {
            let names = self
                .prose
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .filter(|n| !n.is_empty())
                .collect::<std::collections::HashSet<_>>();
            let mut candidates = hits.iter().enumerate().filter_map(|(i, h)| {
                let (namespace, member) = h.location.name.rsplit_once("::")?;
                let owner = namespace.rsplit("::").next()?;
                (h.location.kind == "function"
                    && owner != member
                    && names.contains(owner)
                    && names.contains(member)
                    && (super::compound_identifier(owner) || super::compound_identifier(member)))
                .then_some(i)
            });
            if let Some(i) = candidates.next()
                && candidates.next().is_none()
            {
                hits[..=i].rotate_right(1);
                explicit = true;
            }
        }

        let mode = execution(&self.prose);
        let mut sources = HashMap::new();
        let platform = std::cell::LazyCell::new(|| super::intent::visible_prose(self.raw));
        let mut qualities = vec![None; hits.len()];
        for (i, hit) in hits.iter().enumerate() {
            let loc = &hit.location;
            if loc.kind != "function" {
                continue;
            }
            let python = loc.path.ends_with(".py") && mode.is_some();
            if python {
                let declaration = if loc.start == hit.snippet_start {
                    hit.snippet.lines().next()
                } else {
                    hit.opening_lines.first().map(String::as_str)
                };
                if let Some(line) = declaration {
                    qualities[i] = python_async(line).map(|yes| Some(yes) == mode);
                    continue;
                }
            }
            // Function-only FTS representatives carry coordinates without a
            // preview. Resolve them from the same verified source as cfg peers.
            let cfg = loc.path.ends_with(".rs")
                && loc.start > 1
                && hits.iter().any(|peer| {
                    peer.location.name == loc.name
                        && peer.location.path == loc.path
                        && peer.location.start != loc.start
                });
            if (cfg || (python && loc.start > 0))
                && let Some(Some(hash)) = checked.get(&loc.path)
            {
                if !sources.contains_key(&loc.path) {
                    let src = read(root, &loc.path)?.filter(|s| digest(s) == *hash);
                    sources.insert(loc.path.clone(), src);
                }
                if let Some(source) = &sources[&loc.path] {
                    qualities[i] = if cfg {
                        source
                            .lines()
                            .nth(loc.start - 2)
                            .and_then(|s| cfg_match(s, &platform))
                    } else {
                        source
                            .lines()
                            .nth(loc.start - 1)
                            .and_then(python_async)
                            .map(|yes| Some(yes) == mode)
                    };
                }
            }
        }
        for i in 0..hits.len() {
            if qualities[i] != Some(false) {
                continue;
            }
            let loc = &hits[i].location;
            let (owner, name) = loc.name.rsplit_once("::").unwrap_or(("", &loc.name));
            if let Some(j) = (i + 1..hits.len()).find(|&j| {
                let peer = &hits[j].location;
                if qualities[j] != Some(true) || peer.path != loc.path {
                    return false;
                }
                let (other, method) = peer.name.rsplit_once("::").unwrap_or(("", &peer.name));
                if loc.path.ends_with(".rs") {
                    return loc.name == peer.name;
                }
                // Python's asynchronous protocol prefixes a sync operation
                // with 'a'. Only compare these within the same receiver.
                name == method
                    || (owner == other
                        && (name.strip_prefix('a') == Some(method)
                            || method.strip_prefix('a') == Some(name)))
            }) {
                hits.swap(i, j);
                qualities.swap(i, j);
            }
        }
        Ok(explicit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retain_independent_targets_and_ignore_examples() {
        let q = Query::parse(
            "Read `Buffer.flush`, not `Writer.flush`.\n\n```python\nOther.flush()\n```",
        );
        assert_eq!(
            q.requested.into_iter().collect::<Vec<_>>(),
            ["Buffer::flush"]
        );
        assert!(q.rejected.contains("Writer::flush"));
        assert!(!q.retrieval.contains("Writer.flush"));
        let q = Query::parse("查找 Disk.flush，不要 Disk.flush。");
        assert!(q.rejected.is_empty());
        assert!(q.requested.contains("Disk::flush"));
    }

    #[test]
    fn relation_requests_keep_tests_ahead_of_a_named_implementation() {
        use super::super::literal::line_hit;
        let mut hits = vec![
            line_hit("a.py", "test_remote_drain", 1, String::new()),
            line_hit("a.py", "Remote::drain", 2, String::new()),
        ];
        let q = Query::parse("Which tests cover `Remote.drain`?");
        assert!(q.requested.contains("Remote::drain"));
        q.resolve(&mut hits, Path::new("."), &HashMap::new())
            .unwrap();
        assert_eq!(hits[0].location.name, "test_remote_drain");
    }

    #[test]
    fn platform_preference_ignores_markdown_examples() {
        use super::super::literal::line_hit;
        let root = tempfile::tempdir().unwrap();
        let src = "#[cfg(not(unix))]\nfn run() {}\n#[cfg(unix)]\nfn run() {}";
        std::fs::write(root.path().join("a.rs"), src).unwrap();
        let checked = HashMap::from([("a.rs".into(), Some(digest(src)))]);
        for (text, expected) in [
            ("Find run\n\n```rust\nunix\n```", 2),
            ("Find run on unix", 4),
            ("Find run on non-unix", 2),
        ] {
            let mut hits = vec![2, 4]
                .into_iter()
                .map(|n| {
                    let mut hit = line_hit("a.rs", "run", n, "fn run() {}".into());
                    hit.location.kind = "function".into();
                    hit
                })
                .collect();
            Query::parse(text)
                .resolve(&mut hits, &root.path().canonicalize().unwrap(), &checked)
                .unwrap();
            assert_eq!(hits[0].location.start, expected, "{text}");
        }
    }

    #[test]
    fn separate_owner_and_member_require_both_affirmative_names() {
        use super::super::literal::line_hit;
        for (q, expected) in [
            ("查看缓存 DataStore 的 read_item 实现", 2),
            ("Read read_item in DataStore", 2),
            ("Read read_item, not DataStore", 1),
            ("查看 read_item 实现", 1),
            ("谁调用 DataStore 的 read_item？", 1),
        ] {
            let mut page = vec![
                line_hit("lib.rs", "Other::read_item", 1, String::new()),
                line_hit("lib.rs", "DataStore::read_item", 2, String::new()),
            ];
            for h in &mut page {
                h.location.kind = "function".into();
            }
            Query::parse(q)
                .resolve(&mut page, Path::new("."), &HashMap::new())
                .unwrap();
            assert_eq!(page[0].location.start, expected, "{q}");
        }
    }

    #[test]
    fn conflicting_modifiers_are_neutral() {
        assert_eq!(execution("Compare async with synchronous dispatch"), None);
        assert_eq!(execution("对比异步和同步行为"), None);
        assert_eq!(
            cfg_match("#[cfg(not(windows))]", "windows and non-windows"),
            None
        );
        assert_eq!(cfg_match("#[cfg(all(unix, test))]", "unix"), None);
        assert_eq!(cfg_match("#[cfg(test)]", "testing"), None);
    }
}
