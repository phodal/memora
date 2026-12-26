//! Single-target local delivery. Shared revisions are outside the searchable
//! project library. A grant binds one revision, target, channel and membership.
use crate::{MemoryStore, Review, repository, sensitive, store::SCOPED};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

#[derive(Debug, Copy, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Cli,
    Mcp,
    Hook,
}
impl Channel {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Mcp => "mcp",
            Self::Hook => "hook",
        }
    }
}

pub struct Proposal {
    pub body: String,
    pub condition: String,
    pub topic: String,
    pub group: Option<String>,
    pub previous: Option<i64>,
    pub support: Vec<i64>,
}

fn target_key(path: &Path) -> Result<String> {
    let project = MemoryStore::directory(path)?;
    if let Some(key) = repository::identity(&project) {
        return Ok(format!("git:{key}"));
    }
    let root = Path::new(&project);
    ensure!(!root.join(".git").try_exists()?, "cannot verify Git target");
    let mut digest = blake3::Hasher::new();
    digest.update(project.as_bytes());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = root.metadata()?;
        digest.update(&meta.dev().to_le_bytes());
        digest.update(&meta.ino().to_le_bytes());
    }
    Ok(format!("dir:{}", digest.finalize().to_hex()))
}

fn field(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && s == s.trim()
        && s.len() <= max
        && !s.chars().any(char::is_control)
        && !sensitive(s)
}

// Pin the review transition in addition to the immutable proposal hash. A
// revoke/reopen/approve cycle in the same second invalidates old support.
fn version(db: &Connection, owner: &str, id: i64, now: i64) -> Result<Option<(i64, String)>> {
    Ok(db
        .query_row(
            &format!(
                "{SCOPED} SELECT a.rowid,m.fingerprint FROM scoped m
        JOIN audit a ON a.memory_id=m.id WHERE m.id=?3 AND m.status='active'
        AND a.action='active' ORDER BY a.rowid DESC LIMIT 1"
            ),
            params![owner, now, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub fn supported(db: &Connection, owner: &str, id: i64, now: i64) -> Result<bool> {
    let mut stmt = db.prepare(
        "SELECT memory_id,approval,fingerprint FROM shared_rule_support WHERE revision=?",
    )?;
    let mut rows = stmt.query([id])?;
    while let Some(row) = rows.next()? {
        if version(db, owner, row.get(0)?, now)? != Some((row.get(1)?, row.get(2)?)) {
            return Ok(false);
        }
    }
    Ok(true)
}

struct Topic {
    group: bool,
    choices: BTreeMap<String, (i64, String)>,
}

impl MemoryStore {
    /// Conservative guard for a prompt-time lookup. Repository-scoped
    /// records and independent MCP grants can require a separate query.
    pub fn has_other_recall_sources(&self, now: i64) -> Result<bool> {
        let scope = repository::recall_scope(&self.db, &self.project)?;
        let key = target_key(Path::new(&self.project))?;
        Ok(self.db.prepare_cached(&format!("{scope} SELECT 1 FROM scoped WHERE status='active'
           UNION ALL SELECT 1 FROM shared_rule_grant WHERE target=?3 AND channel='mcp' AND withdrawn_at IS NULL LIMIT 1"))?
           .exists(params![self.project,now,key])?)
    }

    pub fn propose_shared(&self, p: Proposal, now: i64) -> Result<i64> {
        ensure!(
            field(&p.body, 2048)
                && field(&p.condition, 128)
                && field(&p.topic, 128)
                && p.group.as_ref().is_none_or(|s| field(s, 64))
                && p.support.len() <= 32,
            "invalid shared rule"
        );
        let topic = p.topic.to_lowercase();
        let tx = self.db.unchecked_transaction()?;
        if let Some(old) = p.previous {
            ensure!(tx.prepare("SELECT 1 FROM shared_revision WHERE owner=? AND id=? AND topic=? AND state='active'")?.exists(params![self.project,old,topic])?,"replacement must name an active shared revision of the same topic");
        }
        tx.execute("INSERT INTO shared_revision(owner,topic,body,condition,group_name,previous,state,created_at) VALUES(?,?,?,?,?,?,'pending',?)",
            params![self.project,topic,p.body,p.condition,p.group,p.previous,now])?;
        let id = tx.last_insert_rowid();
        for source in p.support {
            let (approval, fingerprint) = version(&tx, &self.project, source, now)?
                .context("support needs a current approved project memory")?;
            tx.execute(
                "INSERT INTO shared_rule_support VALUES(?,?,?,?)",
                params![id, source, approval, fingerprint],
            )?;
        }
        tx.commit()?;
        Ok(id)
    }

    pub fn review_shared(&self, id: i64, action: Review, now: i64) -> Result<()> {
        let (from, to) = match action {
            Review::Approve => ("pending", "active"),
            Review::Reject => ("pending", "rejected"),
            Review::Revoke => ("active", "revoked"),
            Review::Reopen => anyhow::bail!("create a new shared revision"),
        };
        let tx = self.db.unchecked_transaction()?;
        ensure!(tx.execute("UPDATE shared_revision SET state=?,reviewed_at=? WHERE owner=? AND id=? AND state=?",params![to,now,self.project,id,from])?==1,"invalid shared revision or transition");
        if action == Review::Approve {
            ensure!(supported(&tx, &self.project, id, now)?, "support changed");
            let old: Option<i64> = tx.query_row(
                "SELECT previous FROM shared_revision WHERE id=?",
                [id],
                |r| r.get(0),
            )?;
            if let Some(old) = old {
                ensure!(tx.execute("UPDATE shared_revision SET state='superseded' WHERE owner=? AND id=? AND state='active'",params![self.project,old])?==1,"previous revision is no longer active");
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn shared_member(&self, group: &str, target: &Path, join: bool, now: i64) -> Result<()> {
        ensure!(field(group, 64), "invalid group");
        let key = target_key(target)?;
        let tx = self.db.unchecked_transaction()?;
        if join {
            tx.execute("INSERT OR IGNORE INTO shared_member(owner,group_name,target,joined_at) VALUES(?,?,?,?)",params![self.project,group,key,now])?;
        } else {
            tx.execute("UPDATE shared_member SET left_at=? WHERE owner=? AND group_name=? AND target=? AND left_at IS NULL",params![now,self.project,group,key])?;
            tx.execute("UPDATE shared_rule_grant SET withdrawn_at=? WHERE withdrawn_at IS NULL AND member IN (SELECT id FROM shared_member WHERE owner=? AND group_name=? AND target=? AND left_at IS NOT NULL)",params![now,self.project,group,key])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn shared_grant(
        &self,
        id: i64,
        target: &Path,
        channel: Channel,
        grant: bool,
        now: i64,
    ) -> Result<()> {
        let key = target_key(target)?;
        let tx = self.db.unchecked_transaction()?;
        let channel = channel.name();
        if grant {
            let group:Option<String>=tx.query_row("SELECT group_name FROM shared_revision WHERE owner=? AND id=? AND state='active'",params![self.project,id],|r|r.get(0)).context("approve the revision first")?;
            ensure!(supported(&tx, &self.project, id, now)?, "support changed");
            let member: Option<i64> = if let Some(group) = group {
                Some(tx.query_row("SELECT id FROM shared_member WHERE owner=? AND group_name=? AND target=? AND left_at IS NULL",params![self.project,group,key],|r|r.get(0)).context("target is not a member of this group")?)
            } else {
                None
            };
            tx.execute("INSERT OR IGNORE INTO shared_rule_grant(revision,member,target,channel,reference,granted_at) VALUES(?,?,?,?,lower(hex(randomblob(16))),?)",params![id,member,key,channel,now])?;
        } else {
            tx.execute("UPDATE shared_rule_grant SET withdrawn_at=? WHERE target=? AND channel=? AND revision=? AND withdrawn_at IS NULL AND EXISTS(SELECT 1 FROM shared_revision WHERE owner=? AND id=?)",params![now,key,channel,id,self.project,id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Works even when the target checkout was moved or is offline.
    pub fn withdraw_grant(&self, grant: i64, now: i64) -> Result<()> {
        let changed = self.db.execute(
            "UPDATE shared_rule_grant SET withdrawn_at=? WHERE id=? AND withdrawn_at IS NULL
             AND revision IN (SELECT id FROM shared_revision WHERE owner=?)",
            params![now, grant, self.project],
        )?;
        ensure!(changed == 1, "unknown or inactive grant");
        Ok(())
    }

    pub fn shared_list(&self, now: i64) -> Result<Vec<Value>> {
        let mut stmt=self.db.prepare("SELECT id,topic,body,condition,group_name,state,previous FROM shared_revision WHERE owner=? ORDER BY id DESC")?;
        let mut rows = stmt.query([&self.project])?;
        let mut list = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let grants=self.db.prepare("SELECT id,target,channel,withdrawn_at,(SELECT count(*) FROM shared_rule_delivery WHERE grant_id=g.id) FROM shared_rule_grant g WHERE revision=? ORDER BY id")?
                .query_map([id],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"target":r.get::<_,String>(1)?,"channel":r.get::<_,String>(2)?,"withdrawn_at":r.get::<_,Option<i64>>(3)?,"deliveries":r.get::<_,i64>(4)?})))?.collect::<rusqlite::Result<Vec<_>>>()?;
            let support = self
                .db
                .prepare(
                    "SELECT memory_id FROM shared_rule_support WHERE revision=? ORDER BY memory_id",
                )?
                .query_map([id], |r| r.get::<_, i64>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let imported = self
                .db
                .query_row(
                    "SELECT uid,tip FROM team_import WHERE revision=?",
                    [id],
                    |r| Ok(json!({"stream":r.get::<_,String>(0)?,"tip":r.get::<_,String>(1)?})),
                )
                .optional()?;
            list.push(json!({"revision":id,"imported":imported,"topic":row.get::<_,String>(1)?,"body":row.get::<_,String>(2)?,"condition":row.get::<_,String>(3)?,"group":row.get::<_,Option<String>>(4)?,"state":row.get::<_,String>(5)?,"previous":row.get::<_,Option<i64>>(6)?,"support":support,"support_current":supported(&self.db,&self.project,id,now)?,"grants":grants}));
        }
        Ok(list)
    }

    /// Reserve the writer while checking eligibility and recording only lines
    /// that fit the remaining budget. Membership and approval cannot race the
    /// receipt. The output deliberately excludes project and revision IDs.
    pub fn shared_lines(
        &self,
        request: &crate::MemoryRecallRequest,
        channel: Channel,
        now: i64,
        budget: usize,
        cost: impl Fn(&str) -> usize,
    ) -> Result<Vec<String>> {
        Ok(self
            .shared_lines_with_status(request, channel, now, budget, cost)?
            .0)
    }

    /// The second value is true only when no supported rule matched,
    /// before conflicting topics and over-budget lines are withheld.
    pub fn shared_lines_with_status(
        &self,
        request: &crate::MemoryRecallRequest,
        channel: Channel,
        now: i64,
        budget: usize,
        cost: impl Fn(&str) -> usize,
    ) -> Result<(Vec<String>, bool)> {
        let key = target_key(Path::new(&self.project))?;
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        let scope = repository::recall_scope(&tx, &self.project)?;
        let mut candidates: BTreeMap<String, Topic> = BTreeMap::new();
        {
            let mut stmt=tx.prepare(&format!("{scope}
                SELECT r.id,r.owner,r.topic,r.body,r.condition,r.group_name IS NOT NULL,g.id,g.reference
                FROM shared_rule_grant g JOIN shared_revision r ON g.revision=r.id
                WHERE g.target=?3 AND g.channel=?4 AND g.withdrawn_at IS NULL AND r.state='active'
                AND (r.group_name IS NULL OR EXISTS (SELECT 1 FROM shared_member m WHERE m.id=g.member
                  AND m.target=g.target AND m.group_name=r.group_name AND m.owner=r.owner AND m.left_at IS NULL))
                AND NOT EXISTS(SELECT 1 FROM scoped WHERE status='active' AND topic=r.topic)
                ORDER BY r.group_name IS NULL,g.id"))?;
            let mut rows = stmt.query(params![self.project, now, key, channel.name()])?;
            let fields: Vec<_> = std::iter::once(&request.task)
                .chain(&request.files)
                .chain(&request.symbols)
                .map(|s| s.to_lowercase())
                .collect();
            while let Some(row) = rows.next()? {
                let condition: String = row.get(4)?;
                let needle = condition.to_lowercase();
                if !fields.iter().any(|s| s.contains(&needle))
                    || !supported(&tx, row.get_ref(1)?.as_str()?, row.get(0)?, now)?
                {
                    continue;
                }
                let group: bool = row.get(5)?;
                let slot = candidates.entry(row.get(2)?).or_insert_with(|| Topic {
                    group,
                    choices: BTreeMap::new(),
                });
                if slot.group != group {
                    continue;
                }
                let body: String = row.get(3)?;
                let reference: String = row.get(7)?;
                let kind = if group { "group" } else { "personal" };
                let line = format!("[{kind} {reference}] [{condition}] {body}\n");
                slot.choices.entry(body).or_insert((row.get(6)?, line));
            }
        }
        let mut remaining = budget;
        let mut lines = Vec::new();
        let no_matches = candidates.is_empty();
        let mut topics: Vec<_> = candidates.into_values().collect();
        topics.sort_by_key(|topic| !topic.group);
        for Topic { choices, .. } in topics {
            if choices.len() != 1 {
                continue;
            }
            let (id, line) = choices.into_values().next().unwrap();
            if request.limit.is_some_and(|limit| lines.len() >= limit) {
                break;
            }
            let size = cost(&line);
            if size > remaining {
                continue;
            }
            remaining -= size;
            tx.execute(
                "INSERT INTO shared_rule_delivery VALUES(?,?)",
                params![id, now],
            )?;
            lines.push(line);
        }
        tx.commit()?;
        Ok((lines, no_matches))
    }
}
