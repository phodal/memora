//! A local-first context engine for coding agents. Callers supply time in Unix seconds.
//!
//! Host adapters open [`MemoraService`] from `memora-runtime`. [`Center`] remains
//! the compatibility facade for existing Rust callers and tests.
pub use memora_context::{
    Context, ContextEngine, ContextPack, ContextRequest, MemoryExcerpt, MemoryRecallRequest,
    MemoryRecallResult, PackRequest, RecallDemotion, RecallTrace, session,
};
pub use memora_handoff as handoff;
pub use memora_knowledge as knowledge;
pub use memora_memory::source;
pub use memora_memory::{
    Applicability, CodeLocus, Inventory, MemoryApplicability, MemoryStore, Scan, Source, domain::*,
    passage::Passage,
};
#[cfg(feature = "local-model")]
pub use memora_memory::{embedding, reflection};
#[cfg(feature = "local-model")]
pub use memora_model as model;
#[cfg(feature = "web")]
pub use memora_runtime::WorkbenchHandle;
pub use memora_runtime::{self as runtime, MemoraService};
pub use memora_runtime::{ResumePack, TransferReport};
pub use memora_session as portable_session;
pub use memora_storage as storage;
use std::path::Path;

/// Compatibility facade for existing hosts. Opens through [`MemoraService`].
pub struct Center(MemoraService);

impl std::ops::Deref for Center {
    type Target = MemoryStore;
    fn deref(&self) -> &MemoryStore {
        self.0.store()
    }
}
impl std::ops::DerefMut for Center {
    fn deref_mut(&mut self) -> &mut MemoryStore {
        self.0.store_mut()
    }
}
impl Center {
    pub fn open(path: impl AsRef<Path>, project: impl AsRef<Path>) -> anyhow::Result<Self> {
        Ok(Self(MemoraService::open(path, project)?))
    }
    pub fn engine(&self) -> ContextEngine<'_> {
        self.0.engine()
    }
    pub fn context(&self, request: &ContextRequest, now: i64) -> anyhow::Result<Context> {
        self.0.context(request, now)
    }
    pub fn recall(&self, task: &str, budget: usize, now: i64) -> anyhow::Result<Context> {
        self.context(&ContextRequest::new(task, budget), now)
    }
    /// Runtime service backing this compatibility facade.
    pub fn service(&self) -> &MemoraService {
        &self.0
    }
    /// Consume the facade and return the runtime service.
    pub fn into_service(self) -> MemoraService {
        self.0
    }
}

impl From<MemoraService> for Center {
    fn from(service: MemoraService) -> Self {
        Self(service)
    }
}
impl From<Center> for MemoraService {
    fn from(center: Center) -> Self {
        center.0
    }
}

#[cfg(feature = "jev")]
pub mod jev;
#[cfg(feature = "web")]
pub mod web;

/// Shared default for CLI and desktop. Keep personal databases out of the checkout.
pub fn default_database(home: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let dir = memora_storage::data_dir(home);
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&dir)?;
    Ok(dir.join("center.sqlite3"))
}

#[cfg(feature = "mcp")]
pub mod mcp;

#[cfg(feature = "code")]
pub use memora_context::code;
