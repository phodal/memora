//! Shared retrieval primitives: budget metering and evidence providers used
//! across task context, versioned task evidence, and handoff Context Packs.
#[cfg(feature = "code")]
pub(crate) use memora_context::budget;
pub(crate) mod providers;
