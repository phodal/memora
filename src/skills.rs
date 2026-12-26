//! Generate a local validation skill from reviewed, repeatable checkpoint evidence.
//! There is no execution path from a checkpoint command to a shell.
use anyhow::{Context, Result, ensure};
use memora::{MemoraService, code::GitRepo, runtime::DistillCandidate};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Write,
    path::{Path, PathBuf},
};

fn safe_command(command: &str) -> bool {
    if command.len() > 240
        || memora::sensitive(command)
        || !command
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " -_./:".contains(c))
    {
        return false;
    }
    let words: Vec<_> = command.split_whitespace().collect();
    if words.iter().any(|s| {
        s.starts_with('/')
            || s.contains("..")
            || s.contains("://")
            || s.starts_with("--config")
            || s.starts_with("--exec")
            || s.starts_with("--plugin")
    }) {
        return false;
    }
    matches!(
        words.as_slice(),
        ["cargo", "test" | "check" | "clippy", ..]
            | ["go", "test" | "vet", ..]
            | ["npm" | "yarn" | "pnpm", "test", ..]
            | ["pytest" | "ruff", ..]
            | ["python" | "python3", "-m", "pytest" | "unittest", ..]
            | ["dotnet", "test", ..]
            | ["mvn", "test", ..]
    )
}

#[derive(Default)]
struct Runs {
    passes: BTreeMap<String, BTreeSet<String>>,
    failures: BTreeMap<String, BTreeSet<String>>,
}

fn history(service: &MemoraService, candidate: &DistillCandidate) -> Result<Runs> {
    let mut runs = Runs::default();
    let mut stmt = service.connection().prepare(
        "SELECT c.id,v.command,v.status,v.target_paths FROM work_checkpoint c
         JOIN work_checkpoint_validation v ON v.project=c.project AND v.checkpoint_id=c.id
         JOIN work_checkpoint_change f ON f.project=c.project AND f.checkpoint_id=c.id
         WHERE c.project=?1 AND c.review_status='confirmed' AND c.source='native' AND f.path=?2
         AND (?3='' OR f.stable_id=?3) AND (?4='' OR f.symbol_name=?4)
         AND v.command IS NOT NULL AND v.status IN ('passed','failed')
         ORDER BY v.recorded_at,v.id LIMIT 4097",
    )?;
    let evidence = &candidate.evidence;
    let mut rows = stmt.query(params![
        service.project(),
        evidence.path,
        evidence.stable_id,
        evidence.symbol_name
    ])?;
    let mut latest = BTreeMap::new();
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        ensure!(count <= 4096, "too many validations for skill preview");
        let id: String = row.get(0)?;
        let command: String = row.get(1)?;
        let status: String = row.get(2)?;
        let paths: Vec<String> = serde_json::from_str(row.get_ref(3)?.as_str()?)?;
        if !safe_command(&command) || (!paths.is_empty() && !paths.contains(&evidence.path)) {
            continue;
        }
        if status == "failed" {
            runs.failures
                .entry(command.clone())
                .or_default()
                .insert(id.clone());
        }
        if evidence.checkpoints.contains(&id) {
            latest.insert((id, command), status);
        }
    }
    for ((id, command), status) in latest {
        if status == "passed" {
            runs.passes.entry(command).or_default().insert(id);
        }
    }
    runs.passes.retain(|_, ids| ids.len() >= 2);
    runs.failures
        .retain(|command, _| runs.passes.contains_key(command));
    Ok(runs)
}

fn directory(root: &Path, name: &str, create: bool) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for part in [".agents", "skills", name] {
        path.push(part);
        if create && !path.try_exists()? {
            fs::create_dir(&path)?;
        }
        ensure!(
            path.symlink_metadata()?.is_dir() && path.canonicalize()? == path,
            "unsafe skill directory"
        );
    }
    Ok(path)
}

fn skill_name(candidate: &DistillCandidate) -> String {
    let stem = Path::new(&candidate.evidence.path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let label: String = stem
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(28)
        .collect();
    format!(
        "verify-{}-{}",
        if label.is_empty() {
            "change".into()
        } else {
            label.to_ascii_lowercase()
        },
        candidate.id
    )
}

fn render(name: &str, candidate: &DistillCandidate, runs: &Runs) -> String {
    let path = &candidate.evidence.path;
    let mut text = format!(
        "---\nname: {name}\ndescription: Check changes to {path} with validation commands repeated in reviewed local checkpoints.\n---\n\n# Verify changes to `{path}`\n\n## When to use\n\nUse in this repository when a change affects `{path}`. Check that the project configuration and commands still apply.\n\n## Steps\n\n1. Inspect the intended change and affected tests for `{path}`.\n2. Review each command and project scripts before running anything. Use the repository root.\n3. Record each exit status and the checks that actually ran. Historical results do not certify the current tree.\n\n## Validation\n\n"
    );
    for (command, ids) in &runs.passes {
        text.push_str(&format!(
            "- `{command}` passed in {} confirmed checkpoints.\n",
            ids.len()
        ));
    }
    text.push_str("\n## If validation fails\n\n");
    for (command, ids) in &runs.failures {
        text.push_str(&format!("- `{command}` also failed in {} checkpoint(s). Reproduce that failure before changing the implementation.\n",ids.len()));
    }
    text.push_str("Stop on a failed or skipped check. Isolate the first failure, inspect the affected change, then rerun the same command after correcting it. Report unresolved failures.\n");
    text
}

fn record(
    service: &MemoraService,
    candidate: &DistillCandidate,
    checkpoint: &str,
    now: i64,
) -> Result<Value> {
    let db = service.connection();
    let (hash,commands,watermark):(String,String,i64)=db.query_row(
        "SELECT file_hash,commands,validation_watermark FROM skill_installation WHERE memory_id=?",[candidate.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).context("skill not installed")?;
    let file =
        directory(Path::new(service.project()), &skill_name(candidate), false)?.join("SKILL.md");
    let meta = file.symlink_metadata()?;
    ensure!(
        meta.is_file()
            && meta.len() <= 65536
            && blake3::hash(&fs::read(file)?).to_hex().as_str() == hash,
        "installed skill changed"
    );
    let commands: Vec<String> = serde_json::from_str(&commands)?;
    let mut passed = BTreeSet::new();
    let mut failed = false;
    let mut stmt = db.prepare(
        "SELECT v.command,v.status,v.target_paths FROM work_checkpoint_validation v
         JOIN work_checkpoint c ON c.id=v.checkpoint_id AND c.project=v.project
         JOIN work_checkpoint_change f ON f.checkpoint_id=c.id AND f.project=c.project
         WHERE c.project=? AND c.review_status='confirmed' AND c.source='native'
         AND c.id=? AND f.path=? AND v.id>? AND v.command IS NOT NULL",
    )?;
    let mut rows = stmt.query(params![
        service.project(),
        checkpoint,
        candidate.evidence.path,
        watermark
    ])?;
    while let Some(row) = rows.next()? {
        let cmd: String = row.get(0)?;
        let paths: Vec<String> = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
        if commands.contains(&cmd) && (paths.is_empty() || paths.contains(&candidate.evidence.path))
        {
            match row.get_ref(1)?.as_str()? {
                "failed" => failed = true,
                "passed" => {
                    passed.insert(cmd);
                }
                _ => {}
            }
        }
    }
    ensure!(
        failed || passed.len() == commands.len(),
        "a new confirmed checkpoint must show a failure or every required check passing"
    );
    let status = if failed { "failed" } else { "passed" };
    let inserted = db.execute(
        "INSERT OR IGNORE INTO skill_usage VALUES(?,?,?,?)",
        params![candidate.id, checkpoint, status, now],
    )?;
    Ok(
        json!({"memory_id":candidate.id,"checkpoint":checkpoint,"status":status,"recorded":inserted==1}),
    )
}

pub fn run(
    service: &MemoraService,
    id: Option<i64>,
    install: Option<String>,
    receipt: Option<String>,
    now: i64,
) -> Result<Value> {
    let db = service.connection();
    let tx = db.unchecked_transaction()?;
    let repo = GitRepo::open(service.project())?;
    let visible = repo.evidence_paths()?;
    let mut output = Vec::new();
    for candidate in service.distill_candidates(id, now)? {
        if candidate.pattern != "repeated_skill"
            || !matches!(candidate.state.as_str(), "pending" | "active")
        {
            continue;
        }
        if let Some(checkpoint) = &receipt {
            ensure!(candidate.state == "active", "skill memory must be approved");
            let result = record(service, &candidate, checkpoint, now)?;
            tx.commit()?;
            return Ok(result);
        }
        let path = &candidate.evidence.path;
        let file = repo.root().join(path);
        if !visible.contains(path)
            || path.len() > 240
            || !path
                .chars()
                .all(|c| c.is_alphanumeric() || "/_-.".contains(c))
            || memora::sensitive(path)
            || !file.is_file()
            || file.canonicalize()? != file
        {
            continue;
        }
        let runs = history(service, &candidate)?;
        if runs.passes.is_empty() {
            continue;
        }
        ensure!(
            runs.passes.len() <= 32,
            "too many validation commands for one skill"
        );
        let name = skill_name(&candidate);
        let markdown = render(&name, &candidate, &runs);
        let hash = blake3::hash(markdown.as_bytes()).to_hex().to_string();
        let digest = blake3::hash(&serde_json::to_vec(&(&hash, &runs.passes, &runs.failures))?)
            .to_hex()
            .to_string();
        let target = format!(".agents/skills/{name}/SKILL.md");
        let db_digest: Option<String> = db
            .query_row(
                "SELECT digest FROM skill_installation WHERE memory_id=?",
                [candidate.id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(confirmed) = &install {
            ensure!(
                candidate.state == "active" && candidate.conflict.is_none(),
                "approve the candidate and resolve conflicts first"
            );
            ensure!(
                confirmed == &digest,
                "skill preview changed, review the current digest"
            );
            ensure!(db_digest.is_none(), "skill already installed");
            let dir = directory(repo.root(), &name, true)?;
            let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
            tmp.write_all(markdown.as_bytes())?;
            tmp.as_file().sync_all()?;
            let commands = serde_json::to_string(&runs.passes.keys().collect::<Vec<_>>())?;
            tx.execute("INSERT INTO skill_installation VALUES(?,?,?,?,?,(SELECT coalesce(max(id),0) FROM work_checkpoint_validation),?)",
                       params![candidate.id,digest,hash,target,commands,now])?;
            tmp.persist_noclobber(dir.join("SKILL.md"))?;
            tx.commit()?;
            return Ok(json!({"installed":target,"digest":digest,"memory_id":candidate.id}));
        }
        let usage:(i64,i64)=db.query_row("SELECT count(*),count(*) FILTER(WHERE status='failed') FROM skill_usage WHERE memory_id=?",[candidate.id],|r|Ok((r.get(0)?,r.get(1)?)))?;
        output.push(json!({"memory_id":candidate.id,"state":candidate.state,"target":target,"digest":digest,"installed_digest":db_digest,
            "markdown":markdown,"passes":runs.passes,"failures":runs.failures,"usage":{"total":usage.0,"failed":usage.1}}));
    }
    ensure!(
        id.is_none() || !output.is_empty(),
        "no eligible repeated skill with a tracked target and two confirmed runs of the same validation"
    );
    Ok(Value::Array(output))
}
