//! Fill spare source bytes with disjoint statements in the selected files.
use super::*;
use crate::{CodeContext, ContextExcerpt};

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
    let mut extra = vec![];
    let mut shown = HashSet::new();
    let mut guards = HashMap::new();
    for (i, file) in plan.files.iter().enumerate() {
        for e in out
            .targets
            .iter()
            .chain(&out.related_definitions)
            .filter(|e| e.path == file.path)
        {
            shown.extend((e.start..=e.end).map(|n| (i, n)));
        }
    }
    for (i, n) in order {
        let file = &plan.files[i];
        if shown.contains(&(i, n))
            || results.checked.get(&file.path).and_then(Option::as_ref) != Some(&file.hash)
        {
            continue;
        }
        // Retain the consequence of a short branch with its condition.
        let boundaries = guards
            .entry(i)
            .or_insert_with(|| structural::guard_ends(&layouts, file));
        let end = boundaries.get(&n).copied().unwrap_or(n);
        for line in n..=end {
            if !shown.insert((i, line)) {
                continue;
            }
            let cost = file.lines[line - 1].len() + 1;
            if cost > remaining {
                out.truncated = true;
                continue;
            }
            remaining -= cost;
            extra.push((i, line));
        }
    }
    let base = out.targets.len();
    let mut render = |len| -> Result<bool> {
        out.targets.truncate(base);
        for file in plan.render(&extra[..len])?.entries {
            let Some(rank) = out.targets[..base]
                .iter()
                .find(|e| e.path == file.path)
                .map(|e| e.rank)
            else {
                continue;
            };
            for span in file.ranges {
                if span.text.trim().is_empty() || memora_storage::sensitive(&span.text) {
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
    if !extra.is_empty() && !render(extra.len())? {
        let (mut lo, mut hi) = (0, extra.len() - 1);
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
