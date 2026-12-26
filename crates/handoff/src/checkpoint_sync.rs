//! Publish reviewed checkpoint evidence through a dedicated Git ref.

pub mod team;

use crate::checkpoint::{CheckpointCommit, CheckpointDraft, CheckpointSlice, CheckpointStore};
use crate::checkpoint_export::{
    IntentCorrelationPacket, PACKET_SCHEMA, PacketCheckpoint, packet_from_views,
};
use crate::git::{self, git, git_stdin, git_stdout};
use crate::validate;
use anyhow::{Context as _, Result, ensure};
use serde::Serialize;
use std::io::{Read as _, Seek as _};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const REF_PREFIX: &str = "refs/memora/checkpoints/v1/";
const PACKET_PATH: &str = "checkpoint.json";
const PACKET_LIMIT: usize = 512 * 1024;
const TRANSPORT_NAME: &str = "memora-checkpoint";
const PUSH_OBSERVATION_LIMIT: Duration = Duration::from_secs(20);
const BACKGROUND_GIT_LIMIT: Duration = Duration::from_secs(15);

#[derive(Debug, Serialize)]
pub struct CheckpointPush {
    pub id: String,
    pub reference: String,
    pub revision: String,
    pub published: bool,
}

#[derive(Debug, Serialize)]
pub struct CheckpointPull {
    pub id: String,
    pub reference: String,
    pub revision: String,
    pub imported: bool,
}

pub fn push_checkpoint(
    store: &CheckpointStore<'_>,
    repo: &Path,
    remote: &str,
    id: &str,
) -> Result<CheckpointPush> {
    publish_checkpoint(store, &Transport::new(repo, remote, true)?, remote, id)
}

fn publish_checkpoint(
    store: &CheckpointStore<'_>,
    transport: &Transport<'_>,
    remote: &str,
    id: &str,
) -> Result<CheckpointPush> {
    let view = store.show(id)?;
    let id = view.checkpoint.id.clone();
    ensure!(
        view.checkpoint.review_status == "confirmed",
        "checkpoint must be confirmed before publishing"
    );
    ensure!(
        view.checkpoint.source != "entire_import" && !store.is_imported_checkpoint(&id)?,
        "publish a locally recorded checkpoint"
    );
    let reference = checkpoint_ref(&id)?;
    let timestamp = view.checkpoint.updated_at;
    let mut packet = packet_from_views(vec![view], false, timestamp);
    let checkpoint = &mut packet.checkpoints[0];
    checkpoint
        .commits
        .retain(|link| link.review_status == "confirmed");
    checkpoint
        .pull_requests
        .retain(|link| link.review_status == "confirmed");
    verify_packet(&packet, &id)?;
    let bytes = serde_json::to_vec(&packet)?;
    ensure!(
        bytes.len() <= PACKET_LIMIT,
        "checkpoint packet exceeds the size limit"
    );

    let parent = transport.fetch(&reference)?;
    if let Some(parent) = &parent {
        let existing = read_packet(transport.path(), parent, &id)?;
        if existing == bytes {
            return Ok(CheckpointPush {
                id,
                reference,
                revision: parent.clone(),
                published: false,
            });
        }
        let existing: IntentCorrelationPacket = serde_json::from_slice(&existing)?;
        let previous = &existing.checkpoints[0];
        let current = &packet.checkpoints[0];
        ensure!(
            previous.created_at == current.created_at
                && previous.updated_at <= timestamp
                && current.audit.len() > previous.audit.len()
                && current.audit.starts_with(&previous.audit),
            "remote checkpoint has a newer or conflicting publication"
        );
    }
    let revision = write_revision(
        transport.path(),
        &bytes,
        parent.as_deref(),
        timestamp,
        PACKET_PATH,
        "Publish Memora checkpoint",
    )?;
    let refspec = format!("{revision}:{reference}");
    let lease = format!(
        "--force-with-lease={reference}:{}",
        parent.as_deref().unwrap_or("")
    );
    let (status, _) = transport.run(
        transport.command().args([
            "push",
            "--porcelain",
            &lease,
            "--",
            TRANSPORT_NAME,
            &refspec,
        ]),
        "publish checkpoint",
    )?;
    if !status.success() && matches!(transport.list(&reference), Ok(Some(tip)) if tip == revision) {
        // A parallel publisher produced the same revision before our lease was checked.
        return Ok(CheckpointPush {
            id,
            reference,
            revision,
            published: false,
        });
    }
    ensure!(
        status.success(),
        "checkpoint push to configured remote {remote:?} failed with {status}"
    );
    Ok(CheckpointPush {
        id,
        reference,
        revision,
        published: true,
    })
}

/// Wait for Git to publish the expected branch tips before sending the linked
/// metadata. Dry runs and rejected updates leave the advertised refs unchanged.
pub fn publish_after_push(
    store: &CheckpointStore<'_>,
    repo: &Path,
    remote: &str,
    destination: &str,
    input: &str,
) -> Result<()> {
    use std::collections::{BTreeMap, BTreeSet};

    let mut transport = Transport::new(repo, remote, true)?;
    ensure!(
        transport.url == destination,
        "push destination does not match the configured checkpoint remote"
    );
    let links = store.publishable_commit_links()?;
    let mut pending = BTreeMap::new();
    for line in input.lines() {
        let fields: Vec<_> = line.split_ascii_whitespace().collect();
        let [_, local, reference, previous] = fields.as_slice() else {
            anyhow::bail!("malformed Git pre-push input");
        };
        if !reference.starts_with("refs/heads/")
            || local == previous
            || local.bytes().all(|b| b == b'0')
        {
            continue;
        }
        validate::git_object_id(Some(local), "pushed commit")?;
        validate::git_object_id(Some(previous), "previous commit")?;
        ensure!(
            matches!(local.len(), 40 | 64) && previous.len() == local.len(),
            "expected full Git object ids"
        );
        git::git_ok(repo, &["check-ref-format", reference])?;
        let mut ids = BTreeSet::new();
        for (id, sha) in &links {
            // A later push can also deliver an earlier checkpoint when its
            // confirmed commit is still reachable through the pushed branch.
            if git::resolve_commit(repo, sha)?.is_some() && git::is_ancestor(repo, sha, local)? {
                ids.insert(id.as_str());
            }
        }
        if !ids.is_empty() {
            pending.insert(*reference, (*local, ids));
        }
    }

    transport.command_timeout = Some(BACKGROUND_GIT_LIMIT);
    let deadline = Instant::now() + PUSH_OBSERVATION_LIMIT;
    let mut delivered = BTreeSet::new();
    let mut failed = Vec::new();
    while !pending.is_empty() && Instant::now() < deadline {
        let mut command = transport.command();
        command
            .args(["ls-remote", "--refs", "--heads", "--", TRANSPORT_NAME])
            .args(pending.keys());
        let (status, stdout) = output_before(
            &mut command,
            deadline.min(Instant::now() + BACKGROUND_GIT_LIMIT),
        )
        .context("check pushed branch tips")?;
        ensure!(
            status.success(),
            "check pushed branch tips failed with {status}"
        );
        for line in std::str::from_utf8(&stdout)?.lines() {
            let Some((tip, reference)) = line.split_once('\t') else {
                continue;
            };
            if let Some((expected, _)) = pending.get(reference)
                && tip == *expected
                && let Some((_, ids)) = pending.remove(reference)
            {
                for id in ids {
                    if delivered.insert(id)
                        && let Err(error) = publish_checkpoint(store, &transport, remote, id)
                    {
                        failed.push(format!("{id}: {error:#}"));
                    }
                }
            }
        }
        if pending.is_empty() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    ensure!(
        failed.is_empty(),
        "failed to publish checkpoints: {}",
        failed.join(", ")
    );
    Ok(())
}

pub(crate) struct Publication<'a> {
    pub id: &'a str,
    pub previous: Option<&'a str>,
    pub revision: &'a str,
}

pub fn pull_checkpoint(
    store: &CheckpointStore<'_>,
    repo: &Path,
    remote: &str,
    id: &str,
    actor: &str,
    now: i64,
) -> Result<CheckpointPull> {
    let reference = checkpoint_ref(id)?;
    let transport = Transport::new(repo, remote, false)?;
    let revision = transport
        .fetch(&reference)?
        .context("checkpoint ref was not found on the remote")?;
    let previous = store.published_checkpoint(id)?;
    let old_revision = previous.as_ref().map(|(_, revision)| revision.as_str());
    if let Some((local_id, old)) = &previous {
        if old == &revision {
            return Ok(CheckpointPull {
                id: local_id.clone(),
                reference,
                revision,
                imported: false,
            });
        }
        ensure!(
            git::resolve_commit(transport.path(), old)?.is_some()
                && git::is_ancestor(transport.path(), old, &revision)?,
            "remote checkpoint history diverged from the imported revision"
        );
    }
    let data = read_packet(transport.path(), &revision, id)?;
    let mut packet: IntentCorrelationPacket = serde_json::from_slice(&data)?;
    let draft = draft_from_packet(packet.checkpoints.remove(0));
    let imported_id = store.import_published(
        Publication {
            id,
            previous: old_revision,
            revision: &revision,
        },
        draft,
        actor,
        now,
    )?;
    Ok(CheckpointPull {
        id: imported_id,
        reference,
        revision,
        imported: true,
    })
}

struct Transport<'a> {
    repo: &'a Path,
    url: String,
    bare: tempfile::TempDir,
    command_timeout: Option<Duration>,
}

impl<'a> Transport<'a> {
    fn new(repo: &'a Path, remote: &str, push: bool) -> Result<Self> {
        let url = git::checkpoint_remote_url(repo, remote, push)?;
        let bare = git::temporary_checkpoint_repo(repo)?;
        Ok(Self {
            repo,
            url,
            bare,
            command_timeout: None,
        })
    }

    fn path(&self) -> &Path {
        self.bare.path()
    }

    fn command(&self) -> Command {
        let mut command = git(self.repo);
        command
            .arg("--git-dir")
            .arg(self.path())
            .arg("--config-env=remote.memora-checkpoint.url=MEMORA_CHECKPOINT_REMOTE_URL")
            .env("MEMORA_CHECKPOINT_REMOTE_URL", &self.url);
        command
    }

    fn list(&self, reference: &str) -> Result<Option<String>> {
        let (status, stdout) = self.run(
            self.command().args([
                "ls-remote",
                "--exit-code",
                "--refs",
                "--",
                TRANSPORT_NAME,
                reference,
            ]),
            "list checkpoint ref",
        )?;
        if status.code() == Some(2) {
            return Ok(None);
        }
        ensure!(status.success(), "list checkpoint ref failed with {status}");
        let Some((object, _)) = std::str::from_utf8(&stdout)?
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(_, listed_ref)| *listed_ref == reference)
        else {
            return Ok(None);
        };
        validate::git_object_id(Some(object), "remote checkpoint revision")?;
        Ok(Some(object.to_owned()))
    }

    fn fetch(&self, reference: &str) -> Result<Option<String>> {
        if self.list(reference)?.is_none() {
            return Ok(None);
        }
        let refspec = format!("{reference}:{reference}");
        let (status, _) = self.run(
            self.command().args([
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                "--refmap=",
                "--",
                TRANSPORT_NAME,
                &refspec,
            ]),
            "fetch checkpoint ref",
        )?;
        ensure!(
            status.success(),
            "fetch checkpoint ref failed with {status}"
        );
        let tip = git::resolve_commit(self.path(), reference)?
            .context("checkpoint ref must point to a commit")?;
        Ok(Some(tip))
    }

    fn run(&self, command: &mut Command, action: &str) -> Result<(ExitStatus, Vec<u8>)> {
        if let Some(timeout) = self.command_timeout {
            return output_before(command, Instant::now() + timeout)
                .with_context(|| action.to_owned());
        }
        let output = command.output().with_context(|| action.to_owned())?;
        Ok((output.status, output.stdout))
    }
}

fn output_before(command: &mut Command, deadline: Instant) -> Result<(ExitStatus, Vec<u8>)> {
    // A file lets the child emit output while we enforce the deadline.
    let mut stdout = tempfile::tempfile()?;
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(stdout.try_clone()?)
        .spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            stdout.rewind()?;
            let mut bytes = Vec::new();
            stdout.read_to_end(&mut bytes)?;
            return Ok((status, bytes));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = child.kill();
            let _ = child.wait();
            anyhow::bail!("Git command timed out");
        }
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
    }
}

fn checkpoint_ref(id: &str) -> Result<String> {
    validate::text(id, "checkpoint id", 128, true)?;
    ensure!(
        id.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            && !id.starts_with('.')
            && !id.ends_with('.')
            && !id.contains("..")
            && !id.ends_with(".lock"),
        "invalid checkpoint ref identifier"
    );
    Ok(format!("{REF_PREFIX}{id}"))
}

fn verify_packet(packet: &IntentCorrelationPacket, id: &str) -> Result<()> {
    ensure!(
        packet.schema_version == PACKET_SCHEMA
            && !packet.include_proposed
            && packet.checkpoints.len() == 1,
        "invalid checkpoint packet schema"
    );
    let checkpoint = &packet.checkpoints[0];
    ensure!(
        checkpoint.id == id && checkpoint.review_status == "confirmed",
        "checkpoint packet identity or review status does not match ref"
    );
    ensure!(
        checkpoint
            .commits
            .iter()
            .all(|link| link.review_status == "confirmed")
            && checkpoint
                .pull_requests
                .iter()
                .all(|link| link.review_status == "confirmed"),
        "published links must be confirmed"
    );
    verify_text(&serde_json::to_value(packet)?)
}

fn verify_text(value: &serde_json::Value) -> Result<()> {
    use serde_json::Value;
    match value {
        Value::String(text) => {
            validate::text(text, "checkpoint packet text", PACKET_LIMIT, false)?;
            ensure!(
                !crate::checkpoint::contains_local_fs_path(text),
                "checkpoint packet contains a local path"
            );
        }
        Value::Array(values) => {
            for value in values {
                verify_text(value)?;
            }
        }
        Value::Object(fields) => {
            for value in fields.values() {
                verify_text(value)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn read_packet(repo: &Path, revision: &str, id: &str) -> Result<Vec<u8>> {
    let path = format!("{revision}:{PACKET_PATH}");
    let size = String::from_utf8(git_stdout(repo, &["cat-file", "-s", &path])?)?;
    ensure!(
        size.trim().parse::<usize>()? <= PACKET_LIMIT,
        "checkpoint packet exceeds the size limit"
    );
    let bytes = git_stdout(repo, &["cat-file", "blob", &path])?;
    let packet = serde_json::from_slice(&bytes).context("decode published checkpoint packet")?;
    verify_packet(&packet, id)?;
    Ok(bytes)
}

fn write_revision(
    repo: &Path,
    packet: &[u8],
    parent: Option<&str>,
    timestamp: i64,
    path: &str,
    message: &str,
) -> Result<String> {
    let blob = git_stdin(repo, &["hash-object", "-w", "--stdin"], packet)?;
    let tree_line = format!("100644 blob {blob}\t{path}\n");
    let tree = git_stdin(repo, &["mktree"], tree_line.as_bytes())?;
    let mut command = git(repo);
    let date = format!("@{timestamp} +0000");
    command
        .env("GIT_AUTHOR_NAME", "Memora")
        .env("GIT_AUTHOR_EMAIL", "checkpoint@memora.invalid")
        .env("GIT_COMMITTER_NAME", "Memora")
        .env("GIT_COMMITTER_EMAIL", "checkpoint@memora.invalid")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date)
        .args(["commit-tree", &tree, "--no-gpg-sign", "-m", message]);
    if let Some(parent) = parent {
        command.args(["-p", parent]);
    }
    let output = command.output().context("write checkpoint commit")?;
    ensure!(
        output.status.success(),
        "create checkpoint commit failed with {}",
        output.status
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn draft_from_packet(checkpoint: PacketCheckpoint) -> CheckpointDraft {
    CheckpointDraft {
        intent: checkpoint.intent,
        branch: checkpoint.branch,
        source: "native".into(),
        slices: checkpoint
            .sessions
            .into_iter()
            .map(|session| CheckpointSlice {
                session_id: session.session_id,
                agent: session.agent,
                started_at: session.started_at,
                ended_at: session.ended_at,
                turn_id: None,
                turn_index: None,
                prompt_text: None,
                evidence_path: None,
                evidence_position: None,
                evidence_hash: None,
                cwd: None,
            })
            .collect(),
        changes: checkpoint.changes,
        validations: checkpoint.validations,
        commits: checkpoint
            .commits
            .into_iter()
            .map(|link| CheckpointCommit {
                commit_sha: link.commit_sha,
                repo: None,
                confidence: link.confidence,
                confidence_reason: link.reason,
                trailer_key: link.trailer_key,
                review_status: "proposed".into(),
            })
            .collect(),
        pull_requests: checkpoint
            .pull_requests
            .into_iter()
            .map(|mut link| {
                link.review_status = "proposed".into();
                link
            })
            .collect(),
        ..CheckpointDraft::default()
    }
}
