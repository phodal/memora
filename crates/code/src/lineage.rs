//! Bounded change summaries relative to each commit's first parent. Cache immutable Git objects only;
//! branch membership and working-tree visibility are rechecked on every read.
use crate::{CodeIndex, CommitInfo, GitRepo, diff_sources, navigation, read};
use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

mod rank;

const COMMITS: usize = 32;
const FILES: usize = 16;
// Bump when historical source admission changes. Cached summaries contain
// data selected through this policy, so a path-only key is insufficient.
const LINEAGE_ADMISSION_POLICY: &str = "lineage-admission-v2";

fn policy_key(paths: &[&String]) -> Result<String> {
    Ok(blake3::hash(&serde_json::to_vec(&(
        "numstat-v2",
        LINEAGE_ADMISSION_POLICY,
        paths,
    ))?)
    .to_hex()
    .to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeSummary {
    pub path: String,
    pub changes: Vec<String>,
    pub added: usize,
    pub removed: usize,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Lineage {
    pub commit: String,
    pub parent: Option<String>,
    pub timestamp: i64,
    pub subject: String,
    pub rationale: String,
    pub files: Vec<ChangeSummary>,
    pub partial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f32>,
}

fn summarize(
    path: &str,
    old: &str,
    new: &str,
    added: usize,
    removed: usize,
) -> Result<ChangeSummary> {
    let mut changes = Vec::new();
    if crate::parse::supports(path.as_ref()) && old.len() + new.len() <= 256 * 1024 {
        let diff = diff_sources(&[(path, old)], &[(path, new)])?;
        // Semantic diffs use hash maps. Select in source order before
        // truncating so a cold cache cannot change the remaining task budget.
        let mut edits = diff
            .files
            .into_iter()
            .flat_map(|f| f.changes)
            .collect::<Vec<_>>();
        edits.sort_by(|a, b| {
            let key = |c: &crate::diff::EntityChange| c.after_start_line.or(c.before_start_line);
            key(a)
                .cmp(&key(b))
                .then_with(|| (&a.name, &a.kind, &a.new_name).cmp(&(&b.name, &b.kind, &b.new_name)))
        });
        for change in edits.into_iter().take(8) {
            let mut item = format!("{} {}", change.kind, change.name);
            if let Some(new) = change.new_name.filter(|s| s != &change.name) {
                item.push_str(&format!(" -> {new}"));
            }
            changes.push(item.chars().take(120).collect());
        }
    }
    Ok(ChangeSummary {
        path: path.to_owned(),
        changes,
        added,
        removed,
    })
}

impl CodeIndex<'_> {
    fn change_summary(
        &self,
        repo: &GitRepo,
        commit: &CommitInfo,
        visible: &HashSet<String>,
    ) -> Result<Lineage> {
        let all = repo.lineage_stats(commit)?;
        let selected = all
            .iter()
            .filter(|(p, _, _)| visible.contains(p))
            .take(FILES)
            .collect::<Vec<_>>();
        let paths = selected
            .iter()
            .map(|(p, _, _)| p.clone())
            .collect::<Vec<_>>();
        let parent = commit.parents.first().cloned();
        let before = if let Some(base) = &parent {
            repo.blobs(base, &paths)?
        } else {
            Default::default()
        };
        let after = repo.blobs(&commit.id, &paths)?;
        let mut files = Vec::new();
        for (p, added, removed) in selected {
            let Some(new) = after.get(p) else { continue };
            let old = before.get(p).map_or("", String::as_str);
            if navigation::admissible(p, new) && navigation::admissible(p, old) {
                files.push(summarize(p, old, new, *added, *removed)?);
            }
        }
        Ok(Lineage {
            commit: commit.id.clone(),
            parent,
            timestamp: commit.timestamp,
            subject: if memora_storage::sensitive(&commit.subject) {
                String::new()
            } else {
                commit.subject.chars().take(240).collect()
            },
            rationale: repo.rationale(&commit.id)?,
            similarity: None,
            partial: files.len() != all.len(),
            files,
        })
    }

    /// Reuse summaries across a fast-forward, and never publish partial batches on failure.
    pub fn lineage(&self, head: &str) -> Result<Vec<Lineage>> {
        let repo = GitRepo::open(self.project)?;
        self.visible_lineage(&repo, head, &navigation::visible(self.project)?)
    }

    pub(crate) fn visible_lineage(
        &self,
        repo: &GitRepo,
        head: &str,
        visible: &HashSet<String>,
    ) -> Result<Vec<Lineage>> {
        let commits = repo.history(head, COMMITS)?;
        let mut paths = visible.iter().collect::<Vec<_>>();
        paths.sort_unstable();
        let policy = policy_key(&paths)?;
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS code_lineage(
            project TEXT NOT NULL,oid TEXT NOT NULL,policy TEXT NOT NULL,summary TEXT NOT NULL,
            PRIMARY KEY(project,oid));
             CREATE TABLE IF NOT EXISTS code_lineage_vector(
                project TEXT NOT NULL,oid TEXT NOT NULL,model TEXT NOT NULL,digest TEXT NOT NULL,vector BLOB NOT NULL,
                PRIMARY KEY(project,oid), FOREIGN KEY(project,oid) REFERENCES code_lineage(project,oid) ON DELETE CASCADE)",
        )?;
        let mut output = Vec::new();
        let mut pending = Vec::new();
        for commit in &commits {
            let saved: Option<String> = self
                .db
                .prepare_cached(
                    "SELECT summary FROM code_lineage WHERE project=? AND oid=? AND policy=?",
                )?
                .query_row(params![self.project, commit.id, policy], |r| r.get(0))
                .optional()?;
            let mut entry: Lineage = match saved {
                Some(data) => serde_json::from_str(&data)?,
                None => {
                    let entry = self.change_summary(repo, commit, visible)?;
                    pending.push((commit.id.as_str(), serde_json::to_string(&entry)?));
                    entry
                }
            };
            let mut kept = vec![];
            for file in entry.files.drain(..) {
                if visible.contains(&file.path)
                    && let Some(source) = read(repo.root(), &file.path)?
                    && navigation::admissible(&file.path, &source)
                {
                    kept.push(file)
                } else {
                    entry.partial = true;
                }
            }
            entry.files = kept;
            if !entry.files.is_empty() {
                output.push(entry);
            }
        }
        ensure!(
            repo.resolve("HEAD")? == head,
            "HEAD changed during history indexing"
        );
        if !pending.is_empty() {
            let tx = self.db.unchecked_transaction()?;
            for (oid, data) in pending {
                tx.execute(
                    "INSERT OR REPLACE INTO code_lineage VALUES(?,?,?,?)",
                    params![self.project, oid, policy, data],
                )?;
            }
            tx.execute("DELETE FROM code_lineage WHERE project=? AND oid NOT IN (SELECT value FROM json_each(?))",
                params![self.project,serde_json::to_string(&commits.iter().map(|c|&c.id).collect::<Vec<_>>())?])?;
            tx.commit()?;
        }
        Ok(output)
    }
}

impl Lineage {
    /// A grounded description of the change. A missing motivation stays missing.
    pub fn summary(&self) -> String {
        let mut text = format!("{}\n{}", self.subject, self.rationale);
        for f in &self.files {
            text.push_str(&format!(
                "\n{} +{} -{} {}",
                f.path,
                f.added,
                f.removed,
                f.changes.join(", ")
            ));
            if text.len() > 2048 {
                text.truncate(text.floor_char_boundary(2048));
                break;
            }
        }
        text
    }
}

#[cfg(feature = "local-model")]
impl CodeIndex<'_> {
    fn score_changes(&self, commits: &[Lineage], query: &str) -> Result<Vec<f32>> {
        use memora_model::{MODEL, Settings, client, encode};
        ensure!(!memora_storage::sensitive(query), "sensitive query");
        let port = Settings::read(self.db)?.embedding;
        if !self.live_backend_matches_scope()? {
            anyhow::bail!("embedding backend unavailable");
        }
        let namespace: Option<Vec<u8>> = self
            .db
            .query_row(
                "SELECT namespace FROM code_scope WHERE project=?",
                [self.project],
                |r| r.get(0),
            )
            .optional()?;
        let backend = self.stored_backend()?;
        let model = format!("{MODEL}/{port}/{backend}/{namespace:?}");
        let agent = client(4);
        let batch = |texts: &[&str]| match self.encoder {
            Some(enc) => texts
                .iter()
                .map(|t| enc(port, t))
                .collect::<Result<Vec<_>>>(),
            None => encode(&agent, port, texts),
        };
        let prompt = format!(
            "Instruct: Retrieve changes that explain the purpose and behavior of a code revision.\nQuery: {query}"
        );
        let q = batch(&[&prompt])?.remove(0);
        let mut scores = vec![0.; commits.len()];
        let mut missing = vec![];
        for (i, c) in commits.iter().enumerate() {
            let text = c.summary();
            if memora_storage::sensitive(&text) {
                continue;
            }
            let digest = blake3::hash(text.as_bytes()).to_hex().to_string();
            let cached:Option<Vec<u8>>=self.db.prepare_cached("SELECT vector FROM code_lineage_vector WHERE project=? AND oid=? AND model=? AND digest=?")?
                .query_row(params![self.project,c.commit,model,digest],|row|row.get(0)).optional()?;
            if let Some(score) = cached.and_then(|b| q.similarity(&b)) {
                scores[i] = score;
            } else {
                missing.push((i, digest, text));
            }
        }
        for chunk in missing.chunks(8) {
            let texts = chunk.iter().map(|(_, _, s)| s.as_str()).collect::<Vec<_>>();
            let units = batch(&texts)?;
            let tx = self.db.unchecked_transaction()?;
            for ((i, digest, _), v) in chunk.iter().zip(units) {
                let bytes = v.bytes();
                scores[*i] = q.similarity(&bytes).unwrap_or_default();
                tx.execute("INSERT OR REPLACE INTO code_lineage_vector(project,oid,model,digest,vector)
                   SELECT ?1,?2,?3,?4,?5 WHERE EXISTS (SELECT 1 FROM code_lineage WHERE project=?1 AND oid=?2)",
                    params![self.project,commits[*i].commit,model,digest,bytes])?;
            }
            tx.commit()?;
        }
        Ok(scores)
    }
}

impl CodeIndex<'_> {
    /// Semantic ranking is optional. Never lose lexical history if the local
    /// encoder is offline, unconfigured, or incompatible with this build.
    pub fn rank_lineage(&self, commits: &mut [Lineage], query: &str) -> bool {
        for c in commits.iter_mut() {
            c.similarity = None;
        }
        #[cfg(feature = "local-model")]
        if !commits.is_empty()
            && let Ok(scores) = self.score_changes(commits, query)
        {
            for (c, s) in commits.iter_mut().zip(scores) {
                c.similarity = Some(s);
            }
            return true;
        }
        let _ = (commits, query);
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::{fs, process::Command};

    #[test]
    fn summaries_truncate_in_source_order() -> Result<()> {
        let module = |arg: &str| {
            (0..16)
                .rev()
                .map(|i| format!("def item_{i}({arg}):\n    return {arg}\n"))
                .collect::<String>()
        };
        let changes = summarize("app.py", &module("old"), &module("new"), 16, 16)?.changes;
        assert_eq!(
            changes,
            (8..16)
                .rev()
                .map(|i| format!("signature_changed item_{i}"))
                .collect::<Vec<_>>()
        );
        Ok(())
    }

    #[test]
    fn admission_policy_change_does_not_reuse_an_old_lineage_summary() -> Result<()> {
        let root = tempfile::tempdir()?;
        let run = |args: &[&str]| -> Result<()> {
            ensure!(
                Command::new("git")
                    .current_dir(root.path())
                    .args(args)
                    .status()?
                    .success(),
                "git command failed"
            );
            Ok(())
        };
        run(&["init", "-q"])?;
        run(&["config", "user.name", "Test"])?;
        run(&["config", "user.email", "test@example.invalid"])?;
        fs::write(root.path().join("lib.rs"), "fn initial() {}\n")?;
        run(&["add", "lib.rs"])?;
        run(&["commit", "-qm", "initial"])?;
        fs::write(root.path().join("lib.rs"), "fn changed() {}\n")?;
        run(&["commit", "-qam", "actual change"])?;

        let project = root.path().canonicalize()?;
        let project = project.to_str().unwrap();
        let db = Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        let repo = GitRepo::open(project)?;
        let head = repo.resolve("HEAD")?;
        let visible = navigation::visible(project)?;
        let first = index.visible_lineage(&repo, &head, &visible)?;
        let mut paths = visible.iter().collect::<Vec<_>>();
        paths.sort_unstable();
        let old_policy = blake3::hash(&serde_json::to_vec(&("numstat-v2", &paths))?)
            .to_hex()
            .to_string();
        let cached = Lineage {
            commit: head.clone(),
            parent: None,
            timestamp: 0,
            subject: "stale cached subject".into(),
            rationale: String::new(),
            files: vec![],
            partial: false,
            similarity: None,
        };
        ensure!(!first.is_empty(), "fixture should produce lineage");
        db.execute(
            "UPDATE code_lineage SET policy=? WHERE project=? AND oid=?",
            params![old_policy, project, head],
        )?;
        db.execute(
            "UPDATE code_lineage SET summary=? WHERE project=? AND oid=?",
            params![serde_json::to_string(&cached)?, project, head],
        )?;

        let refreshed = index.visible_lineage(&repo, &head, &visible)?;
        let current = refreshed.iter().find(|entry| entry.commit == head).unwrap();
        assert_ne!(current.subject, "stale cached subject");
        Ok(())
    }
}
