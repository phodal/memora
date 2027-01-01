//! Complement a selected declaration with an implementation in the same page.
//! Only the already verified, redacted snapshots can supply source lines.
use super::{CodeContext, CodeIndex, ContextExcerpt, HashSet, Result, gaps, params, sensitive};
use crate::search::{context_concepts::code_terms, query_terms, stem};
use std::{cell::OnceCell, cmp::Reverse};

const MAX_LINES: usize = 48;
const MAX_BYTES: usize = 1536;

// Match a verb in the question with an inflected method name. Require a
// substantial shared root so unrelated short identifiers cannot corroborate it.
fn root(word: &str) -> &str {
    let word = stem(word);
    ["ing", "ed"]
        .into_iter()
        .find_map(|suffix| word.strip_suffix(suffix).filter(|base| base.len() >= 4))
        .unwrap_or(word)
}

pub(super) struct Snapshot {
    pub rank: usize,
    pub hash: String,
    pub source: String,
}

struct Choice {
    file: usize,
    name: String,
    first: usize,
    last: usize,
    strength: usize,
}

// Each call must originate inside the displayed definition. Ignore indirect
// resolutions that would require checking a third file or a guessed target.
const CALLS: &str =
    "SELECT tf.path,tf.digest,t.qualified,t.first_line,t.last_line,s.is_test,c.line,c.returned
 FROM code_file f CROSS JOIN code_symbol s ON s.file=f.id
 CROSS JOIN code_call c ON c.caller=s.id CROSS JOIN code_symbol t ON t.id=c.target
 CROSS JOIN code_file tf ON tf.id=t.file AND tf.project=f.project
 WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.qualified=?4 AND s.kind='function'
 AND c.line BETWEEN ?5 AND ?6 AND c.line BETWEEN s.first_line AND s.last_line
 AND c.resolution!='heuristic' AND c.forwarded IS NULL AND c.declared IS NULL
 AND t.kind='function' AND t.is_test=0 ORDER BY c.line,c.col,t.id LIMIT 64";

pub(super) fn append(
    index: &CodeIndex<'_>,
    out: &mut CodeContext,
    snapshots: &[Snapshot],
    names: &HashSet<&str>,
    terms: &HashSet<&str>,
    remaining: &mut usize,
) -> Result<()> {
    if snapshots.is_empty() || *remaining == 0 {
        return Ok(());
    }
    let page: Vec<_> = snapshots
        .iter()
        .filter_map(|s| {
            out.targets
                .iter()
                .find(|e| e.rank == s.rank)
                .map(|p| (p, s))
        })
        .collect();
    let Some(first) = out.targets.first() else {
        return Ok(());
    };
    let choices = candidates(index, &page, first.rank, names, terms)?;
    let lines: Vec<_> = page.iter().map(|_| OnceCell::<Vec<&str>>::new()).collect();
    let budget = (*remaining).min(MAX_BYTES);
    let mut used = HashSet::new();
    for c in choices.into_iter().take(8) {
        let (primary, source) = page[c.file];
        if c.first == 0
            || c.last < c.first
            || c.last - c.first >= MAX_LINES
            || sensitive(&c.name)
            || !used.insert((c.file, c.first, c.last))
        {
            continue;
        }
        let all = lines[c.file].get_or_init(|| source.source.lines().collect());
        let Some(lines) = all.get(c.first - 1..c.last) else {
            continue;
        };
        if lines.contains(&"[redacted]") {
            continue;
        }
        let ranges = c.uncovered(out, &primary.path);
        if ranges.is_empty() || ranges.len() > 2 {
            continue;
        }
        let before = out.related_definitions.len();
        let mut cost = 0;
        for (start, end) in ranges {
            let snippet = lines[start - c.first..=end - c.first].join("\n");
            if crate::navigation::context_line_cost(&snippet).is_none() || sensitive(&snippet) {
                continue;
            }
            cost += snippet.len();
            out.related_definitions.push(ContextExcerpt {
                rank: primary.rank,
                path: primary.path.clone(),
                name: c.name.clone(),
                start,
                end,
                snippet,
                omitted_ranges: gaps(c.first, c.last, 0, start, end),
            });
        }
        if cost == 0
            || cost > budget
            || crate::navigation::token_count(&serde_json::to_string(out)?)
                > super::DEFAULT_RESPONSE_TOKENS
        {
            out.related_definitions.truncate(before);
            continue;
        }
        *remaining -= cost;
        break;
    }
    Ok(())
}

fn candidates(
    index: &CodeIndex<'_>,
    page: &[(&ContextExcerpt, &Snapshot)],
    first_rank: usize,
    names: &HashSet<&str>,
    terms: &HashSet<&str>,
) -> Result<Vec<Choice>> {
    let roots: HashSet<_> = terms.iter().map(|t| root(t)).collect();
    let support = |name: &str| {
        let words = code_terms(name);
        query_terms(&words)
            .map(root)
            .filter(|w| roots.contains(w))
            .collect::<HashSet<_>>()
            .len()
    };
    let mut choices = Vec::new();
    let has_receiver = names.iter().any(|n| n.starts_with(char::is_uppercase));
    let mut calls = index.db.prepare_cached(CALLS)?;
    let mut methods = index.db.prepare_cached(
        "SELECT s.qualified,s.first_line,s.last_line
        FROM code_file f CROSS JOIN code_symbol s ON s.file=f.id
        WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.kind='function' AND s.is_test=0
        GROUP BY s.qualified HAVING count(*)=1 ORDER BY s.id LIMIT 512",
    )?;
    for (i, &(primary, src)) in page.iter().enumerate() {
        let leading = primary.rank == first_rank;
        let mut rows = calls.query(params![
            index.project,
            primary.path,
            src.hash,
            primary.name,
            primary.start as i64,
            primary.end as i64
        ])?;
        while let Some(row) = rows.next()? {
            let path = row.get_ref(0)?.as_str()?;
            let digest = row.get_ref(1)?.as_str()?;
            let Some(file) = page
                .iter()
                .position(|(p, s)| p.path == path && s.hash == digest)
            else {
                continue;
            };
            let name = row.get_ref(2)?.as_str()?;
            let operation = name.rsplit("::").next().unwrap_or(name);
            let test = row.get::<_, bool>(5)?;
            let line = row.get::<_, u32>(6)? as usize;
            if primary
                .snippet
                .lines()
                .nth(line - primary.start)
                .is_none_or(|s| s == "[redacted]")
            {
                continue;
            }
            let matched = support(operation);
            // An in-file test exercising its implementation, an explicitly
            // mentioned operation, or a call joining two independently ranked files.
            let local_test = test && i == file && leading;
            let returned = row.get::<_, bool>(7)?;
            // A method forwarding to an identically named operation on a
            // different receiver provides an independent link between them.
            let same_operation = primary
                .name
                .rsplit_once("::")
                .is_some_and(|(_, leaf)| leaf == operation && name != primary.name);
            // Short forwarding wrappers have a dedicated, smaller guard
            // allowance. Never bypass it by copying the entire callee.
            if !test && i == file && returned && primary.end - primary.start <= 5 && !same_operation
            {
                continue;
            }
            let delegated = returned && matched > 0;
            let named = names.contains(operation);
            // For an implicit join, favor a call into the leading file or a
            // short helper called by it. A common word in a large secondary
            // routine is too weak to displace the statement planner.
            if i != file && !leading && page[file].0.rank != first_rank && !named && !same_operation
            {
                continue;
            }
            let joined = i != file && matched > 0;
            if (test && !local_test)
                || !(local_test || joined || delegated || named || matched >= 2)
            {
                continue;
            }
            choices.push(Choice {
                file,
                name: name.into(),
                first: row.get::<_, u32>(3)? as usize,
                last: row.get::<_, u32>(4)? as usize,
                strength: matched
                    + usize::from(i != file)
                    + 2 * usize::from(local_test)
                    + usize::from(named),
            });
        }
        // A question can identify the receiver while the first match points
        // at a sibling method or the type itself. Require separate support for
        // the operation. Do not treat the receiver's tokens as a second vote.
        if !has_receiver {
            continue;
        }
        let mut rows = methods.query(params![index.project, primary.path, src.hash])?;
        while let Some(row) = rows.next()? {
            let name = row.get_ref(0)?.as_str()?;
            let Some((owner, method)) = name.rsplit_once("::") else {
                continue;
            };
            if !names.contains(owner) || !owner.starts_with(char::is_uppercase) {
                continue;
            }
            let matched = support(method);
            let sibling = primary.name.rsplit_once("::").is_some_and(|(other, leaf)| {
                other != owner && leaf == method && names.contains(other)
            });
            if sibling
                || (matched > 0
                    && matched == query_terms(&code_terms(method)).count()
                    && support(name) > support(owner))
            {
                choices.push(Choice {
                    file: i,
                    name: name.into(),
                    first: row.get::<_, u32>(1)? as usize,
                    last: row.get::<_, u32>(2)? as usize,
                    strength: matched + 2,
                });
            }
        }
    }
    choices.sort_by_key(|c| (Reverse(c.strength), c.file, c.first));
    Ok(choices)
}

impl Choice {
    fn uncovered(&self, out: &CodeContext, path: &str) -> Vec<(usize, usize)> {
        let mut ranges = Vec::new();
        let mut start = self.first;
        for n in self.first..=self.last + 1 {
            if n > self.last
                || out
                    .targets
                    .iter()
                    .chain(&out.related_definitions)
                    .any(|e| e.path == path && (e.start..=e.end).contains(&n))
            {
                if start < n {
                    ranges.push((start, n - 1));
                }
                start = n + 1;
            }
        }
        ranges
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    fn excerpt(path: &str, rank: usize, name: &str, start: usize, text: &str) -> ContextExcerpt {
        ContextExcerpt {
            rank,
            path: path.into(),
            name: name.into(),
            start,
            end: start + text.lines().count() - 1,
            snippet: text.into(),
            omitted_ranges: vec![],
        }
    }

    #[test]
    fn resolved_calls_only_fill_uncovered_lines_from_verified_snapshots() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().canonicalize()?;
        let caller = "from helpers import allocate_slot\n\ndef submit(record):\n    return allocate_slot(record)";
        let helpers =
            "def count():\n    return 1\n\ndef allocate_slot(record):\n    return record.slot";
        fs::write(dir.join("jobs.py"), caller)?;
        fs::write(dir.join("helpers.py"), helpers)?;
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                Command::new("git")
                    .current_dir(&dir)
                    .args(args)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, dir.to_str().unwrap());
        index.refresh()?;
        let mut out = CodeContext {
            targets: vec![
                excerpt(
                    "jobs.py",
                    1,
                    "submit",
                    3,
                    caller.split_once("\n\n").unwrap().1,
                ),
                excerpt("helpers.py", 2, "count", 1, "def count():\n    return 1"),
            ],
            related_definitions: vec![excerpt(
                "helpers.py",
                2,
                "allocate_slot",
                4,
                "def allocate_slot(record):",
            )],
            relevant_tests: vec![],
            truncated: true,
            literal_only: false,
            semantic: false,
            offline: false,
            stale: vec![],
        };
        let mut page = [
            Snapshot {
                rank: 1,
                hash: crate::digest(caller),
                source: caller.into(),
            },
            Snapshot {
                rank: 2,
                hash: crate::digest(helpers),
                source: helpers.into(),
            },
        ];
        let run = |out: &mut CodeContext, page: &[Snapshot], budget: usize| -> Result<usize> {
            let mut remaining = budget;
            append(
                &index,
                out,
                page,
                &HashSet::new(),
                &HashSet::from(["allocate", "slot", "record"]),
                &mut remaining,
            )?;
            Ok(budget - remaining)
        };
        assert_eq!(run(&mut out, &page[..1], 512)?, 0);
        page[1].hash = "stale".into();
        assert_eq!(run(&mut out, &page, 512)?, 0);
        page[1].hash = crate::digest(helpers);
        page[1].source = helpers.replace("    return record.slot", "[redacted]");
        assert_eq!(run(&mut out, &page, 512)?, 0);
        page[1].source = helpers.into();
        assert_eq!(run(&mut out, &page, 1)?, 0);
        assert_eq!(out.related_definitions.len(), 1);
        assert_eq!(run(&mut out, &page, 512)?, "    return record.slot".len());
        let added = &out.related_definitions[1];
        assert_eq!(
            (added.path.as_str(), added.rank, added.start, added.end),
            ("helpers.py", 2, 5, 5)
        );
        assert_eq!(run(&mut out, &page, 512)?, 0);
        out.related_definitions.truncate(1);
        db.execute("UPDATE code_call SET resolution='heuristic'", [])?;
        assert_eq!(run(&mut out, &page, 512)?, 0);
        Ok(())
    }
}
