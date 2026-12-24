//! Shared retrieval primitives: budget metering and evidence providers used
//! across task context, versioned task evidence, and handoff Context Packs.
#[cfg(feature = "code")]
pub(crate) mod budget;
pub(crate) mod providers;
