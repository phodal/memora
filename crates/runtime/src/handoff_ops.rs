use crate::MemoraService;
use anyhow::{Context as _, Result, ensure};
use memora_context::{Context, ContextRequest};
use memora_handoff::{
    ContinueTarget, Handoff, HandoffDraft, HandoffEnvelope, HandoffStatus, LandingReport,
    LandingRequest, WorkspaceReport, attach_workspace_metadata, detect_branch, detect_head,
    export_envelope, fetch_refs, inspect_workspace, land_workspace, parse_envelope, push_object,
    read_envelope_file, read_ref, render_brief_at, write_envelope_file, write_ref_object,
};
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize)]
pub struct ResumePack {
    pub handoff: Handoff,
    pub workspace: WorkspaceReport,
    pub memory_context: Option<Context>,
    pub context_pack: ResumeContextPack,
    pub brief: String,
    pub landing: LandingReport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
}

/// Structured, bounded handoff context returned to a successor runtime.
///
/// This is deliberately assembled at resume time. It contains a stable
/// handoff reference and the selected local context summary, while credentials,
/// raw transcripts, and runtime state remain outside the pack.
#[derive(Clone, Debug, Serialize)]
pub struct ResumeContextPack {
    pub schema_version: &'static str,
    pub handoff_id: String,
    pub source_content_hash: String,
    pub sections: Vec<&'static str>,
    pub objective: String,
    pub summary: String,
    pub decisions: Vec<String>,
    pub pending_steps: Vec<String>,
    pub blockers: Vec<String>,
    pub changed_files: Vec<String>,
    pub artifact_refs: Vec<String>,
    pub workspace_status: memora_handoff::FreshnessStatus,
    pub memory_selected: Vec<i64>,
    pub memory_bytes: usize,
    pub memory_over_budget: Vec<i64>,
    pub budget_bytes: usize,
    pub truncated: bool,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TransferReport {
    pub handoff: Handoff,
    pub envelope: Option<HandoffEnvelope>,
    pub reference: Option<String>,
    pub object_id: Option<String>,
    pub path: Option<PathBuf>,
    pub imported: Vec<Handoff>,
}

impl MemoraService {
    fn handoff_store(&self) -> Result<memora_handoff::HandoffStore<'_>> {
        memora_handoff::HandoffStore::new(self.store.connection(), self.store.project())
    }

    fn workspace(&self) -> PathBuf {
        PathBuf::from(self.store.project())
    }

    pub fn handoff_create(&self, mut draft: HandoffDraft, now: i64) -> Result<Handoff> {
        attach_workspace_metadata(&self.workspace(), &mut draft)?;
        self.handoff_store()?.create(draft, now)
    }

    pub fn handoff_list(
        &self,
        status: Option<HandoffStatus>,
        limit: usize,
        now: i64,
    ) -> Result<Vec<Handoff>> {
        self.handoff_store()?.list(status, limit, now)
    }

    pub fn handoff_get(&self, key: &str, now: i64) -> Result<Handoff> {
        self.handoff_store()?.resolve(key, now)
    }

    pub fn handoff_export(
        &self,
        key: &str,
        path: Option<&Path>,
        now: i64,
    ) -> Result<TransferReport> {
        let handoff = self.handoff_get(key, now)?;
        let envelope = export_envelope(&handoff)?;
        if let Some(path) = path {
            write_envelope_file(path, &envelope)?;
        }
        let (reference, object_id) = if memora_handoff::is_work_tree(&self.workspace()) {
            let (reference, object_id) =
                write_ref_object(&self.workspace(), &handoff.portable_id, &envelope)?;
            (Some(reference), Some(object_id))
        } else {
            (None, None)
        };
        Ok(TransferReport {
            envelope: Some(envelope),
            reference,
            object_id,
            path: path.map(Path::to_path_buf),
            imported: vec![],
            handoff,
        })
    }

    pub fn handoff_import_envelope(&self, envelope: HandoffEnvelope, now: i64) -> Result<Handoff> {
        memora_handoff::verify_envelope(&envelope)?;
        self.handoff_store()?.import_payload(envelope.payload, now)
    }

    pub fn handoff_import_file(&self, path: &Path, now: i64) -> Result<Handoff> {
        self.handoff_import_envelope(read_envelope_file(path)?, now)
    }

    pub fn handoff_import_json(&self, json: &str, now: i64) -> Result<Handoff> {
        self.handoff_import_envelope(parse_envelope(json.as_bytes())?, now)
    }

    pub fn handoff_push(&self, key: &str, remote: &str, now: i64) -> Result<TransferReport> {
        let exported = self.handoff_export(key, None, now)?;
        let object_id = exported
            .object_id
            .clone()
            .context("handoff export did not write a Git object")?;
        let reference = push_object(
            &self.workspace(),
            remote,
            &exported.handoff.portable_id,
            &object_id,
        )?;
        Ok(TransferReport {
            envelope: exported.envelope,
            reference: Some(reference),
            object_id: Some(object_id),
            path: None,
            imported: vec![],
            handoff: exported.handoff,
        })
    }

    pub fn handoff_pull(
        &self,
        remote: &str,
        key: Option<&str>,
        now: i64,
    ) -> Result<TransferReport> {
        let tokens = if let Some(key) = key {
            let handoff_token = self
                .handoff_store()?
                .resolve(key, now)
                .ok()
                .map(|handoff| handoff.portable_id)
                .unwrap_or_else(|| key.to_string());
            fetch_refs(&self.workspace(), remote, Some(&handoff_token))?
        } else {
            fetch_refs(&self.workspace(), remote, None)?
        };
        let mut imported = Vec::new();
        for token in tokens {
            let envelope = read_ref(&self.workspace(), &token)?;
            imported.push(self.handoff_import_envelope(envelope, now)?);
        }
        let handoff = imported
            .first()
            .cloned()
            .context("no handoff refs were imported")?;
        Ok(TransferReport {
            envelope: None,
            reference: Some(memora_handoff::git_ref_name(&handoff.portable_id)?),
            object_id: None,
            path: None,
            imported,
            handoff,
        })
    }

    pub fn handoff_accept(
        &self,
        key: &str,
        actor: &str,
        successor_session_id: &str,
        capabilities: &[String],
        now: i64,
    ) -> Result<ResumePack> {
        let current = self.handoff_get(key, now)?;
        ensure!(
            current.created_at <= now,
            "handoff was created after the resume time"
        );
        let accepted = self.handoff_store()?.accept(
            current.id,
            actor,
            successor_session_id,
            capabilities,
            now,
        )?;
        self.handoff_resume_record(accepted, now, None, true)
    }

    pub fn handoff_consume(
        &self,
        key: &str,
        successor_session_id: &str,
        now: i64,
    ) -> Result<Handoff> {
        let current = self.handoff_get(key, now)?;
        self.handoff_store()?
            .consume(current.id, successor_session_id, now)
    }

    pub fn handoff_cancel(&self, key: &str, now: i64) -> Result<Handoff> {
        let current = self.handoff_get(key, now)?;
        self.handoff_store()?.cancel(current.id, now)
    }

    pub fn handoff_resume(&self, key: &str, now: i64) -> Result<ResumePack> {
        self.handoff_resume_on(key, now, None)
    }

    pub fn handoff_resume_on(
        &self,
        key: &str,
        now: i64,
        landing: Option<LandingRequest>,
    ) -> Result<ResumePack> {
        let handoff = self.handoff_get(key, now)?;
        self.handoff_resume_record(handoff, now, landing, true)
    }

    pub fn handoff_resume_brief(
        &self,
        key: &str,
        now: i64,
        landing: Option<LandingRequest>,
    ) -> Result<ResumePack> {
        let handoff = self.handoff_get(key, now)?;
        self.handoff_resume_record(handoff, now, landing, false)
    }

    fn handoff_resume_record(
        &self,
        handoff: Handoff,
        now: i64,
        landing: Option<LandingRequest>,
        attach_conversation: bool,
    ) -> Result<ResumePack> {
        ensure!(
            handoff.created_at <= now,
            "handoff was created after the resume time"
        );
        let landing = match landing {
            Some(request) => land_workspace(&self.workspace(), &request)?,
            None => current_landing(&self.workspace())?,
        };
        let inspect_root = landing
            .worktree
            .as_ref()
            .map(|worktree| self.workspace().join(worktree))
            .unwrap_or_else(|| self.workspace());
        let workspace = inspect_workspace(&inspect_root, &handoff)?;
        let mut request = ContextRequest::new(&handoff.objective, 4096);
        request.files = handoff.changed_files.clone();
        let mut warnings = Vec::new();
        let memory_context = if inspect_root == self.workspace() {
            match self.recall(&request, now) {
                Ok(context) => Some(context),
                Err(error) => {
                    warnings.push(format!("memory context unavailable: {error}"));
                    None
                }
            }
        } else {
            warnings
                .push("local memory applicability was not checked in the landed worktree".into());
            None
        };
        let memory_text = memory_context
            .as_ref()
            .map(|context| context.text.as_str())
            .unwrap_or("");
        let mut brief = render_brief_at(&inspect_root, &handoff, &workspace, memory_text);
        let attached = attach_conversation
            .then(|| self.conversation_at_handoff(&handoff.source_session_id, handoff.created_at))
            .flatten();
        if let Some(conversation) = &attached {
            brief.push_str("\n## Conversation\n\n");
            brief.push_str(&conversation.brief);
        }
        let memory_selected = memory_context
            .as_ref()
            .map(|context| context.selected.clone())
            .unwrap_or_default();
        let memory_bytes = memory_context
            .as_ref()
            .map(|context| context.bytes)
            .unwrap_or_default();
        let memory_over_budget = memory_context
            .as_ref()
            .map(|context| context.over_budget.clone())
            .unwrap_or_default();
        let context_pack = ResumeContextPack {
            schema_version: "memora.handoff-context/v1",
            handoff_id: handoff.portable_id.clone(),
            source_content_hash: handoff.content_hash.clone(),
            sections: vec![
                "task",
                "progress",
                "decisions",
                "workspace",
                "memory_context",
                "safety",
            ],
            objective: handoff.objective.clone(),
            summary: handoff.summary.clone(),
            decisions: handoff.decisions.clone(),
            pending_steps: handoff.pending_steps.clone(),
            blockers: handoff.blockers.clone(),
            changed_files: handoff.changed_files.clone(),
            artifact_refs: handoff.artifact_refs.clone(),
            workspace_status: workspace.status,
            memory_selected,
            memory_bytes,
            memory_over_budget: memory_over_budget.clone(),
            budget_bytes: request.budget,
            truncated: !memory_over_budget.is_empty(),
            warnings: {
                let mut warnings = warnings;
                if workspace.status != memora_handoff::FreshnessStatus::Aligned {
                    warnings.extend(workspace.notes.iter().cloned());
                }
                warnings
            },
        };
        let _ = self.persist_resume_pack(&handoff, &context_pack, now);
        Ok(ResumePack {
            handoff,
            workspace,
            memory_context,
            context_pack,
            brief,
            landing,
            session_ref: attached.as_ref().map(|item| item.session_ref.clone()),
            conversation: attached.map(|item| item.brief),
        })
    }

    fn persist_resume_pack(
        &self,
        handoff: &Handoff,
        pack: &ResumeContextPack,
        now: i64,
    ) -> Result<()> {
        let mut content = memora_handoff::empty_content("pending", "pending", now);
        content.task = serde_json::json!({
            "objective": pack.objective,
            "summary": pack.summary,
        });
        content.progress = serde_json::json!({
            "pending_steps": pack.pending_steps,
            "blockers": pack.blockers,
        });
        content.decisions = pack
            .decisions
            .iter()
            .map(|item| serde_json::json!({"summary": item, "provenance": "declared"}))
            .collect();
        content.memory_context = pack
            .memory_selected
            .iter()
            .map(|id| serde_json::json!({"memory_id": id, "provenance": "approved"}))
            .collect();
        content.budget.limit_bytes = pack.budget_bytes;
        content.warnings = pack.warnings.clone();
        content.revision.capture_source = "caller_reported".into();
        memora_handoff::WorkStore::new(self.store.connection(), self.store.project())?
            .persist_session_pack(handoff.id, content, now)?;
        Ok(())
    }
}

fn current_landing(repo: &Path) -> Result<LandingReport> {
    Ok(LandingReport {
        target: ContinueTarget::Local,
        workspace_ref: ".".into(),
        branch: detect_branch(repo)?,
        head: detect_head(repo)?,
        worktree: None,
        stash: None,
        notes: vec!["resume kept the current checkout; pass --on to land elsewhere".into()],
    })
}
