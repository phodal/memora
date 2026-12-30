//! Canonical cross-domain retrieval contracts.
//!
//! The runtime has several presentation-specific envelopes. These types define
//! the stable boundary between retrieval providers and those projections.

use serde::{Deserialize, Serialize};

#[cfg(feature = "code")]
mod task;
#[cfg(feature = "code")]
pub use task::{
    Anchor, Coverage, EvidenceCandidate, EvidenceRef, ProviderBatch, ProviderResult, ProviderState,
};

pub use crate::MemoryRecallResult as ContextResult;
/// Memory recall retains the existing request and result wire formats.
pub use memora_memory::MemoryRecallRequest as RetrievalRequest;

/// A serialized retrieval result for handoff. It contains no live provider state.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HandoffSnapshot {
    pub schema_version: String,
    pub query: String,
    pub created_at: i64,
    pub result: serde_json::Value,
}

impl HandoffSnapshot {
    pub fn new(
        query: impl Into<String>,
        created_at: i64,
        result: impl Serialize,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            schema_version: "memora.retrieval-snapshot/v1".into(),
            query: query.into(),
            created_at,
            result: serde_json::to_value(result)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_preserves_the_serialized_recall_result() -> anyhow::Result<()> {
        let request = RetrievalRequest::new("cache policy", 1024);
        let result = ContextResult::assemble(&[], 1024);
        let snapshot = HandoffSnapshot::new(&request.task, 42, &result)?;
        let restored: HandoffSnapshot = serde_json::from_slice(&serde_json::to_vec(&snapshot)?)?;
        assert_eq!(restored.schema_version, "memora.retrieval-snapshot/v1");
        assert_eq!(restored.query, "cache policy");
        assert_eq!(restored.created_at, 42);
        assert_eq!(restored.result, serde_json::to_value(result)?);
        Ok(())
    }
}
