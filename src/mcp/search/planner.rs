//! Task-only workflow planning. Never expand discovery results or execute tools.
use super::super::reads;
use super::{Index, SHORTLIST, before_exclusions, literal, split_steps, without_assignments};
use rmcp::model::Tool;
use std::collections::{HashMap, HashSet};

pub(super) struct Planner {
    pub reads: HashSet<String>,
    pub paths: HashMap<String, reads::ReadPath>,
    symbol_reads: Vec<String>,
}

impl Planner {
    pub fn new(tools: &[Tool]) -> Self {
        Self {
            reads: tools
                .iter()
                .filter(|t| reads::is_read(t))
                .map(|t| t.name.to_string())
                .collect(),
            paths: reads::paths(tools),
            symbol_reads: tools
                .iter()
                .filter(|t| {
                    reads::is_read(t)
                        && t.input_schema
                            .get("properties")
                            .and_then(|props| props.get("symbol"))
                            .is_some_and(|field| field["type"] == "string")
                        && t.input_schema
                            .get("required")
                            .and_then(|v| v.as_array())
                            .is_some_and(|args| matches!(args.as_slice(), [key] if key == "symbol"))
                })
                .map(|t| t.name.to_string())
                .collect(),
        }
    }
}

impl Index {
    // On a code connection, a symbol cue plus an unambiguous operation
    // can identify a read even when the broad BM25 query is sparse.
    // Literal, prefix, multi-step and non-read plans retain their semantics.
    pub fn focus_symbol<'a>(&'a self, query: &str, plan: &mut Vec<&'a str>) {
        if !self.local_preload || self.hybrid.is_some() || self.reranker.is_some() {
            return;
        }
        let clean = without_assignments(&query.to_ascii_lowercase(), &self.numeric);
        let task = before_exclusions(&clean);
        if split_steps(task).is_some()
            || task.split_whitespace().any(|word| literal(word).is_some())
            || plan
                .first()
                .is_some_and(|name| !self.planner.reads.contains(*name))
            || (!task.contains(char::is_whitespace) && task.ends_with('.'))
        {
            return;
        }
        let symbol = task.contains("函数")
            || task.contains("符号")
            || task
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|word| {
                    matches!(word, "symbol" | "function" | "method" | "class")
                        || word
                            .split_once('_')
                            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
                });
        if !symbol {
            return;
        }
        let mut possible = self.planner.symbol_reads.iter().filter(|name| {
            name.rsplit_once('.')
                .is_some_and(|(_, op)| super::terms::operation_matches(op, task))
        });
        if let Some(name) = possible.next()
            && possible.next().is_none()
            && !self.planner.paths.contains_key(name)
        {
            if plan.is_empty() {
                plan.push(name);
            } else if plan.contains(&name.as_str()) {
                plan.retain(|&n| n == name);
            }
        }
    }

    pub fn preload(&self, query: &str) -> Vec<&str> {
        let lower = query.to_ascii_lowercase();
        let clean = without_assignments(&lower, &self.numeric);
        let task = before_exclusions(&clean);
        let mut names = self.lookup(&clean, self.local_preload).names;
        let Some(&first) = names.first() else {
            return names;
        };
        let planner = &self.planner;
        if let Some((head, _)) = split_steps(task) {
            if planner.reads.contains(first)
                && let Some(&prior) = self.lookup(head, self.local_preload).names.first()
                && prior != first
                && planner.reads.contains(prior)
            {
                names.retain(|n| *n != prior);
                names.insert(1, prior);
            }
        } else if let Some(path) = planner.paths.get(first)
            && !task.split_whitespace().any(|t| literal(t) == Some(first))
            && !path.available(before_exclusions(&lower))
            && !(task.ends_with('.') && !task.contains(char::is_whitespace))
        {
            names.retain(|n| *n != path.provider);
            names.insert(1, path.provider.as_str());
        }
        names.truncate(SHORTLIST);
        names
    }
    // Guided profiles load dependencies before their consumers. Explicit
    // read sequences can fill all slots, but never add an earlier mutation.
    pub fn plan(&self, query: &str) -> Vec<&str> {
        let lower = query.to_ascii_lowercase();
        let task = before_exclusions(&lower);
        let clean = without_assignments(task, &self.numeric);
        if clean.ends_with('.') && !clean.contains(' ') {
            return self.preload(query);
        }
        let mut named = Vec::new();
        for key in clean.split_whitespace().filter_map(literal) {
            if let Some(name) = self.planner.reads.get(key)
                && !named.contains(&name.as_str())
            {
                named.push(name.as_str());
            } else {
                return self.preload(query);
            }
        }
        if named.len() == SHORTLIST && split_steps(&clean).is_some() {
            return named;
        }
        let fallback = self.preload(query);
        if !named.is_empty() || !fallback.iter().all(|n| self.planner.reads.contains(*n)) {
            return fallback;
        }
        let mut plan = Vec::new();
        for name in fallback {
            if let Some(path) = self.planner.paths.get(name)
                && !path.available(task)
                && !plan.contains(&path.provider.as_str())
            {
                plan.push(path.provider.as_str());
            }
            if !plan.contains(&name) {
                plan.push(name);
            }
        }
        plan.truncate(SHORTLIST);
        plan
    }
}
