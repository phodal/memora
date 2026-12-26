use crate::passages::{Selections, fit, merge};
use memora_memory::{
    Memory, MemoryApplicability, State,
    passage::{self, Passage},
};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct MemoryExcerpt {
    pub id: i64,
    /// UTF-8 byte ranges in the approved source memory.
    pub passages: Vec<Passage>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MemoryRecallResult {
    pub text: String,
    pub selected: Vec<i64>,
    pub over_budget: Vec<i64>,
    pub bytes: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drift: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excerpts: Vec<MemoryExcerpt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub demotions: Vec<RecallDemotion>,
    /// Working-tree applicability for selected and withheld memories.
    /// Independent of review state: an approved record can still be stale.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applicability: Vec<MemoryApplicability>,
    /// Code-bound memories excluded from default delivery because their
    /// anchors are stale. Inspect, explain, and verify still show them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withheld: Vec<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<String>,
}

/// Demotion attached to a recalled memory so callers can see why ranking dropped.
#[derive(Debug, Clone, Serialize)]
pub struct RecallDemotion {
    pub id: i64,
    pub demotion: i32,
    pub health: String,
    pub reasons: Vec<String>,
}

struct Included<'a> {
    memory: &'a Memory,
    ranges: Vec<Passage>,
    line: String,
}

fn line(memory: &Memory, ranges: &[Passage]) -> Option<String> {
    if ranges.is_empty() {
        return Some(memory.context_line());
    }
    Some(format!(
        "[#{}] {}\n",
        memory.id,
        passage::render(&memory.content, ranges)?
    ))
}

impl MemoryRecallResult {
    pub fn passages_for(&self, id: i64) -> &[Passage] {
        self.excerpts
            .iter()
            .find(|excerpt| excerpt.id == id)
            .map_or(&[], |excerpt| excerpt.passages.as_slice())
    }

    /// Resolve the selected text from its approved parent. Pack callers preserve
    /// the same excerpts and provenance instead of expanding a long memory again.
    pub fn memory_content(&self, id: i64, content: &str) -> Option<String> {
        if !self.selected.contains(&id) {
            return None;
        }
        match self.excerpts.iter().find(|excerpt| excerpt.id == id) {
            Some(excerpt) => passage::render(content, &excerpt.passages),
            None => Some(content.to_owned()),
        }
    }

    /// Project what would fit if the named pending hits were also eligible.
    /// Only the local reviewer can supply a trial set. This is not a review operation.
    pub(crate) fn trial(
        active: &[Memory],
        mixed: &[Memory],
        ids: &[i64],
        budget: usize,
        limit: Option<usize>,
        passages: &Selections,
        query: &crate::ContextRequest,
    ) -> Self {
        let mut simulation = Vec::new();
        for hit in mixed {
            if hit.state == State::Active || (hit.state == State::Pending && ids.contains(&hit.id))
            {
                let mut candidate = hit.clone();
                candidate.state = State::Active;
                simulation.push(candidate);
            }
        }
        simulation.extend(
            active
                .iter()
                .filter(|hit| !mixed.iter().any(|m| m.id == hit.id))
                .cloned(),
        );
        simulation.truncate(100);
        Self::bounded(&simulation, budget, limit, passages, query)
    }

    pub fn assemble(hits: &[Memory], budget: usize) -> Self {
        Self::bounded(
            hits,
            budget,
            None,
            &Selections::new(),
            &crate::ContextRequest::new("", budget),
        )
    }

    pub(crate) fn bounded(
        hits: &[Memory],
        budget: usize,
        limit: Option<usize>,
        passages: &Selections,
        query: &crate::ContextRequest,
    ) -> Self {
        let mut included = Vec::new();
        let mut over_budget = Vec::new();
        let mut bytes = 0;
        for m in hits.iter().filter(|m| m.state == State::Active) {
            if limit == Some(included.len()) {
                break;
            }
            let mut ranges = Vec::new();
            if let Some(span) = passages.get(&m.id).and_then(|spans| spans.first())
                && (span.start != 0 || span.end != m.content.len())
            {
                ranges.push(*span);
                if let Some(header) = passage::header(&m.content).filter(|h| h.end <= span.start) {
                    ranges.push(header);
                }
                ranges = merge(ranges);
            }
            let Some(mut rendered) = line(m, &ranges) else {
                continue;
            };
            if bytes + rendered.len() > budget && !ranges.is_empty() {
                let span = passages[&m.id][0];
                // Account for the id marker, omission markers and the optional header.
                let header = passage::header(&m.content).filter(|h| h.end <= span.start);
                let overhead =
                    format!("[#{}] …\n\n…\n", m.id).len() + header.map_or(0, |h| h.end + 1);
                if let Some(fitted) = fit(
                    &m.content,
                    span,
                    query,
                    budget.saturating_sub(bytes + overhead),
                ) {
                    ranges = merge(header.into_iter().chain([fitted]).collect());
                    if let Some(fitted_line) = line(m, &ranges) {
                        rendered = fitted_line;
                    }
                }
            }
            if bytes + rendered.len() > budget {
                over_budget.push(m.id);
                continue;
            }
            bytes += rendered.len();
            included.push(Included {
                memory: m,
                ranges,
                line: rendered,
            });
        }
        // Give each relevant record an evidence slot before using spare budget
        // for a second passage from a long record.
        for entry in &mut included {
            if entry.ranges.is_empty() {
                continue;
            }
            let Some(second) = passages
                .get(&entry.memory.id)
                .and_then(|spans| spans.get(1))
            else {
                continue;
            };
            let mut ranges = entry.ranges.clone();
            ranges.push(*second);
            let ranges = merge(ranges);
            let Some(rendered) = line(entry.memory, &ranges) else {
                continue;
            };
            let next = bytes - entry.line.len() + rendered.len();
            if next <= budget {
                bytes = next;
                entry.ranges = ranges;
                entry.line = rendered;
            }
        }
        let text = included
            .iter()
            .map(|entry| entry.line.as_str())
            .collect::<String>();
        let selected = included.iter().map(|entry| entry.memory.id).collect();
        let excerpts = included
            .into_iter()
            .filter(|entry| !entry.ranges.is_empty())
            .map(|entry| MemoryExcerpt {
                id: entry.memory.id,
                passages: entry.ranges,
            })
            .collect();
        Self {
            text,
            selected,
            over_budget,
            bytes,
            drift: Vec::new(),
            excerpts,
            demotions: Vec::new(),
            applicability: Vec::new(),
            withheld: Vec::new(),
            conflicts: Vec::new(),
        }
    }
}
