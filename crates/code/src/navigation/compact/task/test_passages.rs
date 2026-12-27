//! Give explicit test queries a ranked list of source intervals from the test
//! index. None of these intervals assert a caller/callee relationship.
use super::*;

fn nested_in(inner: &crate::search::TestPassage, outer: &crate::search::TestPassage) -> bool {
    let (first, last) = inner.declaration;
    let (start, end) = outer.declaration;
    inner.path == outer.path
        && inner.declaration != outer.declaration
        && start <= first
        && last <= end
        && outer.passage.0 <= last
        && outer.passage.1 >= first
}

impl Plan {
    pub(super) fn prepend_test_passages(
        &mut self,
        index: &CodeIndex<'_>,
        allowed: &HashSet<String>,
        q: &str,
        order: Vec<(usize, usize)>,
        boundaries: &mut Vec<usize>,
        definitions: &mut Vec<super::definitions::Definition>,
    ) -> Result<Vec<(usize, usize)>> {
        if self.items.iter().any(|e| e.origin == Origin::Explicit) {
            return Ok(order);
        }
        let matches = index.test_passages(q, 32)?;
        if matches.is_empty() {
            return Ok(order);
        }
        let mut ranked = Vec::new();
        let mut ends = Vec::new();
        let mut seen = HashSet::new();
        let mut files = HashSet::new();
        let mut tests = Vec::new();
        for m in &matches {
            if matches.iter().any(|other| nested_in(other, m)) {
                continue;
            }
            let Some(file) = self.file(allowed, &m.path, Some(&m.digest))? else {
                continue;
            };
            let (start, end) = m.passage;
            if start == 0
                || m.declaration.0 == 0
                || end > self.files[file].lines.len()
                || !(m.declaration.0..=m.declaration.1).contains(&start)
                || !(start..=m.declaration.1).contains(&end)
            {
                continue;
            }
            if !files.contains(&file) && files.len() == self.limit {
                continue;
            }
            files.insert(file);
            tests.push(super::definitions::Definition::test_passage(
                file,
                m.declaration,
                m.passage,
            ));
            ranked.extend((start..=end).filter_map(|line| {
                let coord = (file, line);
                seen.insert(coord).then_some(coord)
            }));
            if ends.last() != Some(&ranked.len()) {
                ends.push(ranked.len());
            }
        }
        if ranked.is_empty() {
            return Ok(order);
        }
        let mut previous = 0;
        for end in boundaries.drain(..) {
            for &(file, line) in &order[previous..end] {
                if (files.contains(&file) || files.len() < self.limit) && seen.insert((file, line))
                {
                    files.insert(file);
                    ranked.push((file, line));
                }
            }
            previous = end;
            if ends.last() != Some(&ranked.len()) {
                ends.push(ranked.len());
            }
        }
        *boundaries = ends;
        *definitions = tests;
        Ok(ranked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn test_passages_stay_in_scope_and_require_current_source() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.to_str().expect("test project path");
        let path = "test_journal.cjs";
        let tests = "const t = require('tap')
t.test('journal restart', t => {
    t.test('retry after a missing frame', t => {
        t.equal(replay(missingFrame), 'retry the missing frame')
        t.end()
    })
    t.test('empty journal', t => {
        t.equal(replay([]), 'empty')
        t.end()
    })
    t.end()
})
";
        fs::write(root.join(path), tests)?;
        fs::write(
            root.join("journal.py"),
            "def replay(missing_frame):\n    return 'retry the missing frame'\n",
        )?;
        for args in [["init", "-q"], ["add", "."]] {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        let q = "Find the test that retries after a missing journal frame.";
        let retrieve = |allowed: &HashSet<String>| -> Result<Vec<(String, usize, usize)>> {
            let mut plan = Plan {
                project: project.into(),
                head: None,
                id: String::new(),
                files: vec![],
                items: vec![],
                trace_items: vec![],
                limit: 12,
                semantic: false,
                offline: false,
            };
            let mut definitions = vec![];
            let order = plan.prepend_test_passages(
                &index,
                allowed,
                q,
                vec![],
                &mut vec![],
                &mut definitions,
            )?;
            assert_eq!(order.is_empty(), definitions.is_empty());
            Ok(definitions
                .into_iter()
                .map(|d| {
                    let (file, start, end) = d.coordinates();
                    (plan.files[file].path.clone(), start, end)
                })
                .collect())
        };
        let allowed = visible(project)?;
        let found = retrieve(&allowed)?;
        assert_eq!(found.first(), Some(&(path.into(), 3, 6)), "{found:?}");
        assert!(found.iter().all(|(p, first, _)| p == path && *first != 2));
        assert!(retrieve(&HashSet::new())?.is_empty());
        assert!(
            index
                .test_passages("Which implementation retries a missing frame?", 32)?
                .is_empty()
        );
        fs::write(
            root.join(path),
            tests.replace("missing frame", "closed journal"),
        )?;
        assert!(retrieve(&allowed)?.is_empty());
        Ok(())
    }
}
