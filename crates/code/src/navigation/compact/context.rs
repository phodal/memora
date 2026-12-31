//! Fill spare source bytes with disjoint statements in the selected files.
use super::*;
use crate::{CodeContext, ContextExcerpt};

// A line of closing delimiters can finish a block, but is not useful as
// a separate excerpt. Extras::admit also charges the newline on each line.
pub(crate) fn context_line_cost(text: &str) -> Option<usize> {
    text.chars()
        .any(|c| !c.is_whitespace() && !matches!(c, '}' | ')' | ']' | ';' | ','))
        .then_some(text.len() + 1)
}

// A body line can outrank its condition. Resolve both to the same short
// syntax range before charging bytes or truncating the serialized response.
fn guard_ranges(layouts: &Layouts, file: &File) -> HashMap<usize, (usize, usize)> {
    let mut ranges = HashMap::new();
    let mut guards: Vec<_> = structural::guard_ends(layouts, file).into_iter().collect();
    guards.sort_unstable();
    for (start, end) in guards {
        for line in start..=end {
            ranges.entry(line).or_insert((start, end));
        }
    }
    ranges
}

#[derive(Default)]
struct Extras {
    // Includes ranges already considered but too large for the remaining page.
    visited: HashSet<(usize, usize)>,
    lines: Vec<(usize, usize)>,
    ends: Vec<usize>,
}

impl Extras {
    fn admit(
        &mut self,
        i: usize,
        file: &File,
        (start, end): (usize, usize),
        remaining: &mut usize,
    ) -> bool {
        let before = self.lines.len();
        let mut cost = 0;
        for n in start..=end {
            if self.visited.insert((i, n)) {
                cost += file.lines[n - 1].len() + 1;
                self.lines.push((i, n));
            }
        }
        if cost > *remaining {
            self.lines.truncate(before);
            return false;
        }
        if self.lines.len() != before {
            *remaining -= cost;
            self.ends.push(self.lines.len());
        }
        true
    }
}

pub(crate) fn append_context_blocks(
    index: &CodeIndex<'_>,
    (query, prompt): (&str, &str),
    results: &Results,
    out: &mut CodeContext,
    mut remaining: usize,
    token_limit: Option<usize>,
) -> Result<()> {
    let allowed = out
        .targets
        .iter()
        .filter(|e| results.checked.get(&e.path).is_some_and(Option::is_some))
        .map(|e| e.path.clone())
        .collect::<HashSet<_>>();
    if allowed.is_empty() {
        return Ok(());
    }
    let mut plan = Plan {
        head: None,
        id: String::new(),
        project: index.project.into(),
        files: vec![],
        items: vec![],
        trace_items: vec![],
        limit: allowed.len(),
        semantic: false,
        offline: false,
    };
    let layouts = Layouts::default();
    let seeds = plan.collect(
        index,
        (prompt, query),
        &allowed,
        Some(results),
        true,
        &layouts,
    )?;
    plan.focus(prompt, &layouts);
    plan.routes(index, &allowed, &seeds, prompt)?;
    plan.statements(&layouts, prompt);
    plan.blocks(prompt, &layouts);
    // Forwarding is optional, as in the full task planner.
    let _ = plan.forwarding(index, &seeds, query, &layouts);
    let order = plan.order_blocks(&mut vec![], std::iter::empty());
    let mut extra = Extras::default();
    let mut guards = HashMap::new();
    for (i, file) in plan.files.iter().enumerate() {
        for e in out
            .targets
            .iter()
            .chain(&out.related_definitions)
            .filter(|e| e.path == file.path)
        {
            extra.visited.extend((e.start..=e.end).map(|n| (i, n)));
        }
    }
    for (i, n) in order {
        let file = &plan.files[i];
        if extra.visited.contains(&(i, n))
            || results.checked.get(&file.path).and_then(Option::as_ref) != Some(&file.hash)
        {
            continue;
        }
        let boundaries = guards
            .entry(i)
            .or_insert_with(|| guard_ranges(&layouts, file));
        let range = boundaries.get(&n).copied().unwrap_or((n, n));
        if !extra.admit(i, file, range, &mut remaining) {
            out.truncated = true;
        }
    }
    let base = out.targets.len();
    let mut render = |groups: usize| -> Result<bool> {
        out.targets.truncate(base);
        let len = if groups == 0 {
            0
        } else {
            extra.ends[groups - 1]
        };
        for file in plan.render(&extra.lines[..len])?.entries {
            let Some(rank) = out.targets[..base]
                .iter()
                .find(|e| e.path == file.path)
                .map(|e| e.rank)
            else {
                continue;
            };
            for span in file.ranges {
                if context_line_cost(&span.text).is_none() || memora_storage::sensitive(&span.text)
                {
                    continue;
                }
                out.targets.push(ContextExcerpt {
                    rank,
                    path: file.path.clone(),
                    name: String::new(),
                    start: span.start,
                    end: span.end,
                    snippet: span.text,
                    omitted_ranges: vec![],
                });
            }
        }
        match token_limit {
            Some(limit) => Ok(token_count(&serde_json::to_string(&out)?) <= limit),
            None => Ok(true),
        }
    };
    if !extra.ends.is_empty() && !render(extra.ends.len())? {
        let (mut lo, mut hi) = (0, extra.ends.len() - 1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if render(mid)? {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        render(lo)?;
        out.truncated = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_closers_do_not_justify_planning_another_excerpt() {
        for text in ["", "\t ", "  };", "  ]),\n }"] {
            assert_eq!(context_line_cost(text), None);
        }
        for text in ["x", "  try {", "  中", "  []", "  ()", "  {};", "a()\n  };"] {
            assert_eq!(context_line_cost(text), Some(text.len() + 1));
        }
    }

    #[test]
    fn guard_and_body_share_one_budget_boundary() {
        let file = File {
            path: "lib.rs".into(),
            hash: String::new(),
            lines: "fn run() {\nif ready && pending {\n    send();\n}\nfinish();\n}"
                .lines()
                .map(str::to_owned)
                .collect(),
        };
        let ranges = guard_ranges(&Layouts::default(), &file);
        assert_eq!(ranges[&3], (2, 4));
        for order in [[2, 3], [3, 2]] {
            let mut small = Extras::default();
            let mut remaining = 12;
            for n in order {
                small.admit(0, &file, ranges[&n], &mut remaining);
            }
            assert!(small.lines.is_empty() && small.ends.is_empty());
            assert_eq!(remaining, 12);
            assert!(small.admit(0, &file, (5, 5), &mut remaining));
            assert_eq!(small.lines, [(0, 5)]);
        }
        let mut full = Extras::default();
        full.visited.insert((0, 2));
        let mut remaining = 14;
        assert!(full.admit(0, &file, ranges[&3], &mut remaining));
        assert_eq!(full.lines, [(0, 3), (0, 4)]);
        assert_eq!(full.ends, [2]);
        assert_eq!(remaining, 0);
    }
}
