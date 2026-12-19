use crate::MemoraService;
use anyhow::{Result, ensure};
use memora_handoff::{ContinueTarget, DirtyPolicy, LandingReport, LandingRequest, land_workspace};
use memora_session::{
    ConvertOptions, ExportTarget, MAX_INPUT_BYTES, Provider, SessionDocument, convert_path,
    convert_text, export_session, read_session, write_session,
};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ContinueRequest {
    pub source: ContinueSource,
    pub provider: Provider,
    pub target: ContinueTarget,
    pub name: Option<String>,
    pub branch: Option<String>,
    pub dirty: DirtyPolicy,
    pub include_uncommitted: bool,
}

#[derive(Clone, Debug)]
pub enum ContinueSource {
    Path(PathBuf),
    Text(String),
}

#[derive(Clone, Debug, Serialize)]
pub struct ContinuePack {
    pub schema_version: &'static str,
    pub provider: String,
    pub session_id: String,
    pub native_session_id: Option<String>,
    pub title: Option<String>,
    pub item_count: usize,
    pub warnings: Vec<String>,
    pub landing: LandingReport,
    pub session_ref: String,
    pub brief: String,
}

#[derive(Clone, Debug)]
pub struct AttachedConversation {
    pub session_ref: String,
    pub brief: String,
}

impl MemoraService {
    pub fn session_convert(
        &self,
        text: &str,
        provider: Provider,
        portable: bool,
        export: ExportTarget,
    ) -> Result<String> {
        ensure!(
            text.len() <= MAX_INPUT_BYTES,
            "session input exceeds byte limit"
        );
        let report = convert_text(
            text,
            &ConvertOptions {
                provider: Some(provider),
                native_session_id: None,
                portable,
            },
        )?;
        export_session(&report.session, export)
    }

    pub fn continue_on(&self, request: &ContinueRequest) -> Result<ContinuePack> {
        let report = match &request.source {
            ContinueSource::Path(path) => convert_path(
                path,
                &ConvertOptions {
                    provider: Some(request.provider),
                    native_session_id: None,
                    portable: request.target == ContinueTarget::Bundle,
                },
            )?,
            ContinueSource::Text(text) => {
                ensure!(
                    text.len() <= MAX_INPUT_BYTES,
                    "session input exceeds byte limit"
                );
                convert_text(
                    text,
                    &ConvertOptions {
                        provider: Some(request.provider),
                        native_session_id: None,
                        portable: request.target == ContinueTarget::Bundle,
                    },
                )?
            }
        };
        let landing = land_workspace(
            Path::new(self.store.project()),
            &LandingRequest {
                target: request.target,
                name: request
                    .name
                    .clone()
                    .or_else(|| report.session.header.title.clone()),
                branch: request.branch.clone(),
                dirty: request.dirty,
                include_uncommitted: request.include_uncommitted,
            },
        )?;
        let mut session = report.session;
        if session.header.workspace.branch.is_none() {
            session.header.workspace.branch = landing.branch.clone();
        }
        if session.header.workspace.head.is_none() {
            session.header.workspace.head = landing.head.clone();
        }
        for note in &landing.notes {
            if !session
                .header
                .warnings
                .iter()
                .any(|warning| warning == note)
            {
                session.header.warnings.push(note.clone());
            }
        }
        let relative = format!(".memora/sessions/{}.jsonl", session.header.id);
        let path = Path::new(self.store.project()).join(&relative);
        write_session(&path, &session)?;
        let brief = export_session(&session, ExportTarget::Brief)?;
        fs::write(path.with_extension("brief.md"), &brief)?;
        Ok(ContinuePack {
            schema_version: "memora.continue/v1",
            provider: report.provider.as_str().into(),
            session_id: session.header.id.clone(),
            native_session_id: session.header.native_session_id.clone(),
            title: session.header.title.clone(),
            item_count: session.items.len(),
            warnings: session.header.warnings.clone(),
            landing,
            session_ref: relative,
            brief,
        })
    }

    pub fn attached_conversation(&self, source_session_id: &str) -> Option<AttachedConversation> {
        lookup_conversation(Path::new(self.store.project()), source_session_id)
    }
}

fn lookup_conversation(project: &Path, source_session_id: &str) -> Option<AttachedConversation> {
    let dir = project.join(".memora/sessions");
    let entries = fs::read_dir(&dir).ok()?;
    let mut matched: Option<(String, SessionDocument)> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(session) = read_session(&path) else {
            continue;
        };
        let native = session.header.native_session_id.as_deref();
        if session.header.id == source_session_id || native == Some(source_session_id) {
            let relative = format!(".memora/sessions/{}", path.file_name()?.to_string_lossy());
            matched = Some((relative, session));
            break;
        }
    }
    let (session_ref, session) = matched?;
    let brief = export_session(&session, ExportTarget::Brief).ok()?;
    Some(AttachedConversation { session_ref, brief })
}
