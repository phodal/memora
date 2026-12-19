//! L2 application runtime: project-bound service facade plus optional workbench orchestration.
//!
//! Host adapters (CLI, MCP, Web HTTP, Desktop) open a [`MemoraService`] and call
//! through it. Enable the `workbench` feature for sync, indexing, model workers,
//! ACP chat, connect, [`Workbench`] command dispatch, and [`WorkbenchHandle`].

#[cfg(feature = "workbench")]
mod agents;
#[cfg(feature = "workbench")]
mod chat;
#[cfg(feature = "workbench")]
pub mod chat_dock;
#[cfg(feature = "workbench")]
mod connect;
#[cfg(feature = "workbench")]
mod context;
#[cfg(feature = "workbench")]
mod host;
#[cfg(feature = "workbench")]
mod indexing;
#[cfg(feature = "workbench")]
mod library;
#[cfg(feature = "workbench")]
pub mod models;
#[cfg(feature = "workbench")]
pub mod native;
#[cfg(feature = "workbench")]
mod sync;
#[cfg(feature = "workbench")]
mod workbench;

#[cfg(feature = "workbench")]
pub use host::WorkbenchHandle;
#[cfg(feature = "cli-translation")]
pub use indexing::translate::CliTranslation;
#[cfg(feature = "workbench")]
pub use workbench::{Command, Workbench};

#[cfg(all(test, feature = "workbench"))]
mod navigation_tests;

use anyhow::Result;
use memora_context::{Context, ContextEngine, ContextRequest};
use memora_handoff::HandoffStore;
use memora_memory::MemoryStore;
use std::ops::{Deref, DerefMut};
use std::path::Path;

/// Unified host entry for a project-bound memory store and context engine.
///
/// CLI, MCP, Web, and Desktop open this type (or the compatible `Center` facade
/// re-exported by the root `memora` crate) instead of wiring `MemoryStore` themselves.
pub struct MemoraService {
    store: MemoryStore,
}

impl Deref for MemoraService {
    type Target = MemoryStore;
    fn deref(&self) -> &MemoryStore {
        &self.store
    }
}

impl DerefMut for MemoraService {
    fn deref_mut(&mut self) -> &mut MemoryStore {
        &mut self.store
    }
}

impl MemoraService {
    pub fn open(path: impl AsRef<Path>, project: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            store: MemoryStore::open(path, project)?,
        })
    }

    pub fn from_store(store: MemoryStore) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &MemoryStore {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut MemoryStore {
        &mut self.store
    }

    pub fn into_store(self) -> MemoryStore {
        self.store
    }

    pub fn engine(&self) -> ContextEngine<'_> {
        ContextEngine::for_store(&self.store)
    }

    pub fn context(&self, request: &ContextRequest, now: i64) -> Result<Context> {
        self.engine().recall(request, now)
    }

    pub fn recall(&self, request: &ContextRequest, now: i64) -> Result<Context> {
        self.context(request, now)
    }

    /// Access project-scoped structured session handoffs.
    pub fn handoffs(&self) -> Result<HandoffStore<'_>> {
        HandoffStore::new(self.store.connection(), self.store.project())
    }
}

/// Re-export the L0 crates so hosts can depend on runtime alone later.
pub use memora_handoff as handoff;
pub use memora_model as model;
pub use memora_storage as storage;

#[cfg(test)]
mod tests {
    use super::*;
    use memora_memory::{Kind, Proposal};

    #[test]
    fn service_opens_a_project_and_recalls_approved_memory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut service = MemoraService::open(":memory:", dir.path())?;
        let id = service.propose(
            "local",
            Proposal {
                kind: Kind::Decision,
                content: "Keep the runtime boundary thin".into(),
                topic: None,
                valid_until: None,
                replaces: None,
            },
            1,
        )?;
        service.review(id, memora_memory::Review::Approve, "local", 2)?;
        let context = service.recall(&ContextRequest::new("runtime boundary", 4096), 3)?;
        assert!(context.text.contains("runtime boundary") || context.selected.contains(&id));
        assert_eq!(
            service.project(),
            dir.path().canonicalize()?.to_str().unwrap()
        );
        let _ = storage::unix_now();
        let _ = model::client(1);
        Ok(())
    }
}
