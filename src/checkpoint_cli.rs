use super::*;

#[derive(Subcommand)]
pub(super) enum CheckpointCmd {
    /// Create a native checkpoint from intent, sessions, files, commits and PRs.
    Create {
        intent: String,
        #[arg(long)]
        work_item: Option<String>,
        #[arg(long = "session")]
        sessions: Vec<String>,
        #[arg(long = "commit")]
        commits: Vec<String>,
        #[arg(long = "pr")]
        pull_requests: Vec<i64>,
        #[arg(long = "validation")]
        validations: Vec<String>,
        #[arg(long = "file")]
        files: Vec<String>,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        started: Option<i64>,
        #[arg(long)]
        ended: Option<i64>,
    },
    /// Correlate recent commits with checkpoints and imported sessions.
    Correlate {
        #[arg(long)]
        range: Option<String>,
        #[arg(long, default_value_t = 32)]
        limit: usize,
    },
    /// List native checkpoints in the bound project.
    List {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// Show one checkpoint graph.
    Show { id: String },
    /// Find checkpoints linked to a commit SHA.
    ForCommit { sha: String },
    /// Find checkpoints linked to a pull request number.
    ForPr { number: i64 },
    /// Find checkpoints that changed a symbol.
    ForSymbol { symbol: String },
    /// Confirm or reject a proposed checkpoint and its links.
    Review {
        id: String,
        #[arg(long, conflicts_with = "reject")]
        approve: bool,
        #[arg(long, conflicts_with = "approve")]
        reject: bool,
    },
    /// Import Entire checkpoints from local refs or a configured Git remote.
    ImportEntire {
        /// Fetch checkpoints from this configured Git remote before importing.
        #[arg(long, value_name = "NAME")]
        remote: Option<String>,
    },
    /// Publish the reviewed evidence for a checkpoint to a configured Git remote.
    Push {
        id: String,
        #[arg(long, value_name = "NAME")]
        remote: String,
    },
    /// Pull a published checkpoint for local review.
    Pull {
        id: String,
        #[arg(long, value_name = "NAME")]
        remote: String,
    },
    /// Print a Memora-Checkpoint trailer for opt-in commit hooks.
    Trailer { id: String },
    /// Install, inspect or run optional Git capture hooks.
    Hook {
        #[command(subcommand)]
        action: CheckpointHookCmd,
    },
    /// Export a portable evidence packet for confirmed checkpoints.
    Export {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        commit: Option<String>,
        #[arg(long)]
        pr: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        include_proposed: bool,
        #[arg(long, default_value = "json")]
        format: String,
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
pub(super) enum CheckpointHookCmd {
    /// Install checkpoint capture hooks and optionally publish after Git pushes.
    Install {
        /// Enable checkpoint publication for pushes to this configured remote.
        #[arg(long, value_name = "NAME")]
        publish_remote: Option<String>,
    },
    /// Remove only the Memora-managed hook block.
    Uninstall,
    /// Show the resolved hooks path and installation state.
    Status,
    /// Insert a Harness-Session trailer. Never fails a commit.
    PrepareCommitMsg {
        message_file: PathBuf,
        source: Option<String>,
        commit: Option<String>,
    },
    /// Insert a Harness-Session trailer after the user message exists.
    CommitMsg { message_file: PathBuf },
    /// Correlate only the newly created HEAD commit. Never fails a commit.
    PostCommit,
    #[command(hide = true)]
    PrePush { remote: String, destination: String },
    #[command(hide = true)]
    PublishAfterPush { remote: String },
}

fn write_export(
    exported: memora::runtime::CheckpointExportOutput,
    destination: Option<&std::path::Path>,
) -> Result<()> {
    let body = if exported.format == "markdown" {
        exported.markdown.unwrap_or_default()
    } else {
        serde_json::to_string_pretty(&exported.packet)?
    };
    if let Some(path) = destination {
        std::fs::write(path, body)?;
    } else {
        print!("{body}");
        if !body.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

pub(super) fn checkpoint_publish_worker(
    project: &Path,
    db: &Path,
    remote: &str,
    destination: &str,
) -> Result<()> {
    use std::io::{Read, Seek};
    use std::process::Stdio;

    let mut input = tempfile::tempfile()?;
    let bytes = io::copy(&mut io::stdin().lock().take(1024 * 1024 + 1), &mut input)?;
    if bytes == 0 {
        return Ok(());
    }
    ensure!(bytes <= 1024 * 1024, "Git pre-push input exceeds 1 MiB");
    input.rewind()?;

    // Detached from Git's pipes so an upload can never delay the code push.
    let hooks = memora::handoff::resolve_hooks_dir(project)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(hooks.join("memora-checkpoint-push.log"))?;
    std::process::Command::new(std::env::current_exe()?)
        .arg("--project")
        .arg(project)
        .arg("--db")
        .arg(db)
        .args(["checkpoint", "hook", "publish-after-push", "--", remote])
        .env("MEMORA_CHECKPOINT_PUSH_LOCATION", destination)
        .stdin(input)
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()?;
    Ok(())
}

pub(super) fn run(
    service: &mut MemoraService,
    action: CheckpointCmd,
    db: &Path,
    t: i64,
) -> Result<()> {
    match action {
        CheckpointCmd::Create {
            intent,
            work_item,
            sessions,
            commits,
            pull_requests,
            validations,
            files,
            prompt,
            started,
            ended,
        } => output(service.checkpoint_create(
            memora::runtime::CheckpointCreate {
                intent,
                work_item_id: work_item,
                sessions,
                commits,
                pull_requests,
                validations,
                files,
                prompt,
                started_at: started,
                ended_at: ended,
                ..Default::default()
            },
            "local",
            t,
        )?),
        CheckpointCmd::Correlate { range, limit } => {
            output(service.checkpoint_correlate(range.as_deref(), limit, "local", t)?)
        }
        CheckpointCmd::List { limit } => output(service.checkpoint_list(limit)?),
        CheckpointCmd::Show { id } => output(service.checkpoint_show(&id)?),
        CheckpointCmd::ForCommit { sha } => output(service.checkpoint_for_commit(&sha)?),
        CheckpointCmd::ForPr { number } => output(service.checkpoint_for_pr(number)?),
        CheckpointCmd::ForSymbol { symbol } => output(service.checkpoint_for_symbol(&symbol)?),
        CheckpointCmd::Review {
            id,
            approve,
            reject,
        } => {
            ensure!(approve || reject, "pass --approve or --reject");
            output(service.checkpoint_review(&id, approve, "local", t)?)
        }
        CheckpointCmd::ImportEntire { remote } => output(match remote {
            Some(remote) => service.checkpoint_import_entire_remote(&remote, "local", t)?,
            None => service.checkpoint_import_entire("local", t)?,
        }),
        CheckpointCmd::Push { id, remote } => output(service.checkpoint_push(&remote, &id)?),
        CheckpointCmd::Pull { id, remote } => {
            output(service.checkpoint_pull(&remote, &id, "local", t)?)
        }
        CheckpointCmd::Trailer { id } => {
            println!("{}", service.checkpoint_trailer(&id)?);
            Ok(())
        }
        CheckpointCmd::Hook { action } => match action {
            CheckpointHookCmd::Install { publish_remote } => {
                let executable =
                    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("memora"));
                output(service.checkpoint_hook_install_with_publication(
                    &executable,
                    db,
                    publish_remote.as_deref(),
                )?)
            }
            CheckpointHookCmd::Uninstall => output(service.checkpoint_hook_uninstall()?),
            CheckpointHookCmd::Status => output(service.checkpoint_hook_status()?),
            CheckpointHookCmd::PrepareCommitMsg { .. }
            | CheckpointHookCmd::CommitMsg { .. }
            | CheckpointHookCmd::PostCommit
            | CheckpointHookCmd::PrePush { .. }
            | CheckpointHookCmd::PublishAfterPush { .. } => Ok(()),
        },
        CheckpointCmd::Export {
            id,
            commit,
            pr,
            branch,
            limit,
            include_proposed,
            format,
            output: destination,
        } => {
            let exported = service.checkpoint_export(
                memora::runtime::CheckpointExport {
                    id,
                    commit,
                    pr,
                    branch,
                    limit,
                    include_proposed,
                    format,
                },
                t,
            )?;
            write_export(exported, destination.as_deref())
        }
    }
}
