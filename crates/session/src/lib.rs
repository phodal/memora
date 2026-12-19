//! Universal agent session JSONL and converters across products.
//!
//! Native transcripts from Claude Code, Codex, Cursor, Pi, Orca and Omnigent
//! are normalized into `memora.session/v1`. Conversion keeps conversation
//! turns, tool calls and workspace identity, and redacts likely secrets.
//! Absolute source paths stay out of the portable records.

mod convert;
mod export;
mod jsonl;
mod model;
mod redact;

pub use convert::{
    ConvertOptions, ConvertReport, Provider, convert_path, convert_text, detect_provider,
};
pub use export::{ExportTarget, export_session, render_brief};
pub use jsonl::{parse_session, read_session, write_session};
pub use model::{
    SCHEMA, SessionDocument, SessionHeader, SessionItem, SessionItemKind, SessionRole, WorkspaceRef,
};

pub const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_ITEMS: usize = 20_000;
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
