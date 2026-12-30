//! Project-scoped storage, import, review and optional local indexing. No UI or agent runtime.
pub mod applicability;
mod collect;
pub mod curation;
pub mod domain;
pub mod knowledge_read;
pub mod lifecycle;
mod locus;
pub mod passage;
pub mod repository;
pub mod retrieval;
mod schema;
pub mod shared;
mod support;
pub use retrieval::MemoryRecallRequest;
pub mod store;
mod strength;
mod vitality;
pub use applicability::{Applicability, CheckedLocus, ConfirmationState, MemoryApplicability};
pub use collect::{Inventory, MigrationInventory, Scan, Source, extract_evidence_text};
pub use domain::*;
pub use knowledge_read::KnowledgeMemory;
pub use lifecycle::{LifecycleReview, LifecycleSnapshot};
pub use locus::CodeLocus;
pub use memora_source as source;
pub use store::MemoryStore;
pub use strength::Strength;
pub use support::MemorySupport;
pub use vitality::{VitalityReceipt, VitalityStats};
#[cfg(feature = "local-model")]
pub mod embedding;
#[cfg(feature = "local-model")]
pub mod models;
#[cfg(feature = "local-model")]
pub mod reflection;
#[cfg(feature = "local-model")]
pub use memora_model;

#[cfg(feature = "local-model")]
pub use embedding::cached_neighbors;
#[cfg(not(feature = "local-model"))]
pub fn cached_neighbors(
    _: &rusqlite::Connection,
    _: &str,
    _: &[&Memory],
) -> anyhow::Result<std::collections::BTreeMap<usize, usize>> {
    Ok(Default::default())
}
