//! Pure planning shared by local previews and agent-facing task delivery.
use anyhow::{Result, ensure};
use memora_code::TaskPlan;
use serde::Serialize;
use std::collections::HashSet;
#[derive(Clone, Copy)]
pub struct TaskContextRequest<'a> {
    pub query: &'a str,
    pub intent: &'a str,
    pub budget: usize,
    pub sessions: bool,
    pub semantic: bool,
    pub workspace: &'a str,
}

pub use TaskContextRequest as TaskRequest;
pub struct TaskIntent {
    pub history: bool,
    pub rules: bool,
}

impl TaskIntent {
    pub fn wants_history(&self) -> bool {
        self.history
    }

    // The protocol exposes one mode. Keep both requests for allocation
    // even when neither has exclusive priority in the response.
    pub fn mode(&self) -> &'static str {
        match (self.history, self.rules) {
            (true, false) => "why",
            (false, true) => "should",
            _ => "what",
        }
    }
}

pub fn intent(hint: &str, q: &str, roles: &str) -> Result<TaskIntent> {
    match hint {
        "what" | "why" | "should" => {
            return Ok(TaskIntent {
                history: hint == "why",
                rules: hint == "should",
            });
        }
        "auto" => {}
        _ => anyhow::bail!("expected auto, what, why or should"),
    }
    let prose = TaskPlan::intent_prose(q);
    let mut history = false;
    let mut rules = false;
    for row in roles.lines() {
        let mut fields = row.split('\t');
        let (Some(form), Some(role), Some(kind)) = (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        for (start, _) in prose.match_indices(form) {
            let tail = &prose[start + form.len()..];
            if form.is_ascii()
                && (prose[..start].ends_with(|c: char| c.is_ascii_alphanumeric())
                    || tail.starts_with(|c: char| c.is_ascii_alphanumeric()))
            {
                continue;
            }
            if kind == "noun" && !TaskPlan::task_head(tail) {
                continue;
            }
            // Technical phrases such as "abort reason when ..." describe
            // behavior in the requested source. Treat a reason/cause as
            // project history only when its complement is a rationale phrase
            // ("for ...", "of ...") or the noun closes the request.
            if role == "why"
                && kind == "noun"
                && matches!(form, "reason" | "reasons" | "cause" | "causes")
                && !tail.trim_start().is_empty()
                && !matches!(
                    tail.trim_start().split_whitespace().next(),
                    Some("for" | "of")
                )
            {
                continue;
            }
            history |= role == "why";
            rules |= role == "should";
        }
    }
    Ok(TaskIntent { history, rules })
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextInput {
    Code,
    History,
    Knowledge,
    ApprovedMemory,
}

pub use ContextInput as EvidenceSource;

impl ContextInput {
    pub fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "code" => Self::Code,
            "history" => Self::History,
            "knowledge" => Self::Knowledge,
            "approved_memory" => Self::ApprovedMemory,
            _ => anyhow::bail!("expected source code, history, knowledge or approved_memory"),
        })
    }
}

/// Explicit opt-in; absence of these options keeps the legacy task JSON.
#[derive(Clone, Copy)]
pub struct TaskEvidenceOptions<'a> {
    pub sources: &'a [EvidenceSource],
    pub expected_head: Option<&'a str>,
    pub review_base: Option<&'a str>,
}

pub struct QueryPlan<'a> {
    pub q: &'a str,
    pub intent: &'a str,
    pub sources: Vec<EvidenceSource>,
    pub semantic: bool,
    pub history_requested: bool,
}

impl<'a> QueryPlan<'a> {
    pub fn new(
        request: &TaskRequest<'a>,
        options: &TaskEvidenceOptions<'_>,
        roles: &str,
    ) -> Result<Self> {
        let mut sources = options.sources.to_vec();
        ensure!(
            !sources.is_empty() && sources.iter().collect::<HashSet<_>>().len() == sources.len(),
            "expected distinct task sources"
        );
        ensure!(
            !request.sessions,
            "task evidence does not include raw sessions"
        );
        let q = request.query.trim();
        ensure!(
            !q.is_empty() && q.len() <= 4096 && !memora_memory::sensitive(q),
            "invalid or sensitive query"
        );
        let task_intent = intent(request.intent, q, roles)?;
        let intent = task_intent.mode();
        sources.sort_by_key(|source| match (intent, source) {
            ("why", EvidenceSource::History) | ("should", EvidenceSource::ApprovedMemory) => 0,
            (_, EvidenceSource::Code) => 1,
            (_, EvidenceSource::Knowledge) => 2,
            _ => 3,
        });
        Ok(Self {
            q,
            intent,
            sources,
            semantic: request.semantic,
            history_requested: task_intent.wants_history(),
        })
    }

    pub fn uses(&self, source: EvidenceSource) -> bool {
        self.sources.contains(&source)
    }
}
