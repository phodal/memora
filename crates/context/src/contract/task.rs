//! Shared task evidence before the runtime applies its budget and wire format.
use crate::task::EvidenceSource;
use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::collections::VecDeque;

/// Candidates, source revision and the count dropped during verification.
pub type ProviderBatch = Result<(Vec<EvidenceCandidate>, Option<String>, usize)>;

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Anchor {
    Lines {
        start: usize,
        end: usize,
    },
    CodeEdge {
        line: usize,
        from: String,
        to: String,
        relation: String,
    },
    Bytes {
        ranges: Vec<memora_memory::passage::Passage>,
    },
    Document {
        locator: String,
    },
    Record,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize)]
pub struct EvidenceRef {
    pub provider: EvidenceSource,
    pub record: String,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    pub anchor: Anchor,
}

#[derive(Clone, Serialize)]
pub struct EvidenceCandidate {
    #[serde(rename = "ref")]
    pub reference: EvidenceRef,
    pub kind: String,
    pub provenance: &'static str,
    pub rank: usize,
    pub excerpt: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderState {
    Available,
    NoMatch,
    BudgetLimited,
    Unverifiable,
    Unavailable,
}

#[derive(Clone, Serialize)]
pub struct Coverage {
    pub source: EvidenceSource,
    pub state: ProviderState,
    /// Lifecycle of the evidence emitted by this provider. This is kept at
    /// provider scope because individual candidates already carry their
    /// revision, digest and anchor in `EvidenceRef`.
    pub lifecycle: &'static str,
    /// Highest-level grounding represented by the provider. `mixed` means
    /// candidates can carry different modalities and must be inspected.
    pub grounding: &'static str,
    /// Whether the caller should independently inspect the returned source
    /// before treating it as a claim about the project.
    pub verification_required: bool,
    pub candidates: usize,
    pub selected: usize,
    pub deduplicated: usize,
    pub budget_omitted: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub ranked_unmaterialized_lines: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub filtered_unverifiable: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

pub struct ProviderResult {
    pub coverage: Coverage,
    pub items: VecDeque<EvidenceCandidate>,
}

impl ProviderResult {
    pub fn new(
        source: EvidenceSource,
        result: ProviderBatch,
        ranked_unmaterialized_lines: usize,
    ) -> Self {
        // Error text may contain local paths or query material. Only emit the
        // provider identity and a distinct unavailable state.
        let (state, items, revision, rejected, ranked_unmaterialized_lines) = match result {
            Ok((items, revision, rejected)) => (
                if !items.is_empty() {
                    ProviderState::Available
                } else if ranked_unmaterialized_lines > 0 {
                    ProviderState::BudgetLimited
                } else if rejected > 0 {
                    ProviderState::Unverifiable
                } else {
                    ProviderState::NoMatch
                },
                items,
                revision,
                rejected,
                ranked_unmaterialized_lines,
            ),
            Err(_) => (ProviderState::Unavailable, Vec::new(), None, 0, 0),
        };
        Self {
            coverage: Coverage {
                source,
                state,
                lifecycle: match source {
                    EvidenceSource::History => "historical",
                    EvidenceSource::Code
                    | EvidenceSource::Knowledge
                    | EvidenceSource::ApprovedMemory => "current",
                },
                grounding: match source {
                    EvidenceSource::Code => "observed",
                    EvidenceSource::History => "observed",
                    EvidenceSource::ApprovedMemory => "approved",
                    EvidenceSource::Knowledge => "mixed",
                },
                verification_required: !matches!(source, EvidenceSource::ApprovedMemory),
                candidates: items.len() + rejected,
                selected: 0,
                deduplicated: 0,
                budget_omitted: 0,
                ranked_unmaterialized_lines,
                filtered_unverifiable: rejected,
                revision,
            },
            items: items.into(),
        }
    }
}
