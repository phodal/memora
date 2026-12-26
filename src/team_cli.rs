//! Explicit publication only. Each imported version is a separate, ungranted
//! local proposal, even if the previous one had already been approved.
use super::*;
use memora_handoff::team::{Packet, Remote, Rule};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

#[derive(Subcommand)]
pub(super) enum TeamCmd {
    /// Publish one reviewed group revision. A revoked publication sends a tombstone.
    Push {
        revision: i64,
        #[arg(long)]
        remote: String,
    },
    /// Propagate outstanding withdrawals without publishing any new text.
    Retract {
        #[arg(long)]
        remote: String,
    },
    /// Fetch only changed streams into a local group for independent review.
    Pull {
        #[arg(long)]
        remote: String,
        #[arg(long)]
        group: String,
        #[arg(long, default_value_t = 32)]
        limit: usize,
    },
}

struct Publication {
    packet: Packet,
    expected: Option<String>,
}

fn publication(s: &MemoraService, revision: i64, endpoint: &str, now: i64) -> Result<Publication> {
    let tx = s.connection().unchecked_transaction()?;
    let (state,rule)=tx.query_row(
        "SELECT state,body,topic,condition FROM shared_revision WHERE owner=? AND id=? AND group_name IS NOT NULL
         AND state IN ('active','revoked','superseded')",params![s.project(),revision],
        |r|Ok((r.get::<_,String>(0)?,Rule{body:r.get(1)?,topic:r.get(2)?,condition:r.get(3)?})))
        .context("only a reviewed local group revision can be published")?;
    let (root,depth,foreign):(i64,i64,bool)=tx.query_row(
        "WITH RECURSIVE history(id,prev,depth) AS (
            SELECT id,previous,1 FROM shared_revision WHERE id=?1
            UNION ALL SELECT r.id,r.previous,h.depth+1 FROM shared_revision r
            JOIN history h ON r.id=h.prev WHERE r.group_name IS NOT NULL AND h.depth<1024)
         SELECT min(id),max(depth),EXISTS(SELECT 1 FROM team_import JOIN history ON revision=history.id) FROM history",
        [revision],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    ensure!(
        !foreign && depth < 1024,
        "cannot republish imported rules or an incomplete lineage"
    );
    tx.execute(
        "INSERT OR IGNORE INTO team_stream VALUES(?,lower(hex(randomblob(16))))",
        [root],
    )?;
    let uid: String = tx.query_row("SELECT uid FROM team_stream WHERE root=?", [root], |r| {
        r.get(0)
    })?;
    let previous: Option<(String, i64, i64)> = tx
        .query_row(
            "SELECT tip,version,revision FROM team_sent WHERE endpoint=? AND uid=?",
            params![endpoint, uid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let active =
        state == "active" && memora_memory::shared::supported(&tx, s.project(), revision, now)?;
    if !active {
        ensure!(
            previous.as_ref().is_some_and(|p| p.2 == revision),
            "only the last published revision can be withdrawn"
        );
    }
    let packet = Packet {
        id: uid,
        version: depth * 2 + i64::from(!active),
        rule: active.then_some(rule),
    };
    ensure!(
        previous.as_ref().is_none_or(|p| packet.version >= p.1),
        "newer publication already exists"
    );
    tx.commit()?;
    Ok(Publication {
        packet,
        expected: previous.map(|p| p.0),
    })
}

fn acknowledge(
    s: &MemoraService,
    endpoint: &str,
    uid: &str,
    revision: i64,
    version: i64,
    tip: &str,
) -> Result<()> {
    let tx = s.connection().unchecked_transaction()?;
    let changed=tx.execute(
        "INSERT INTO team_sent(endpoint,uid,revision,version,tip) VALUES(?,?,?,?,?)
         ON CONFLICT(endpoint,uid) DO UPDATE SET revision=excluded.revision,version=excluded.version,tip=excluded.tip
         WHERE team_sent.version<=excluded.version",params![endpoint,uid,revision,version,tip])?;
    ensure!(changed == 1, "newer publication already recorded");
    tx.execute(
        "DELETE FROM team_attempt WHERE endpoint=? AND uid=? AND version<=?",
        params![endpoint, uid, version],
    )?;
    Ok(tx.commit()?)
}

fn recover(s: &MemoraService, remote: &Remote<'_>) -> Result<()> {
    let endpoint = remote.key();
    let pending=s.connection().prepare(
        "SELECT a.uid,a.revision,a.version,a.tip FROM team_attempt a JOIN shared_revision r ON r.id=a.revision
         WHERE r.owner=? AND a.endpoint=?")?.query_map(params![s.project(),endpoint],|r|Ok((
             r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?)))?
         .collect::<rusqlite::Result<Vec<_>>>()?;
    if !pending.is_empty() {
        let tips = remote.tips()?;
        for (uid, revision, version, tip) in pending {
            if tips.get(&uid) == Some(&tip) {
                acknowledge(s, &endpoint, &uid, revision, version, &tip)?;
            }
        }
    }
    Ok(())
}

fn push(
    s: &MemoraService,
    remote: &Remote<'_>,
    revision: i64,
    now: i64,
    only_retract: bool,
) -> Result<Value> {
    let endpoint = remote.key();
    let Publication { packet, expected } = publication(s, revision, &endpoint, now)?;
    ensure!(
        !only_retract || packet.rule.is_none(),
        "withdrawal state changed"
    );
    let tip = remote.push(&packet, expected.as_deref(), now, |tip| {
        // Check again after the network round-trip and persist the exact Git
        // object before sending it. Recovery never resends a superseded body.
        let current = publication(s, revision, &endpoint, now)?;
        ensure!(
            current.packet == packet && current.expected == expected,
            "publication changed, retry"
        );
        s.connection().execute(
            "INSERT OR IGNORE INTO team_attempt VALUES(?,?,?,?,?)",
            params![endpoint, packet.id, revision, packet.version, tip],
        )?;
        Ok(())
    })?;
    acknowledge(s, &endpoint, &packet.id, revision, packet.version, &tip)?;
    Ok(
        json!({"stream":packet.id,"version":packet.version,"tip":tip,"changed":expected.as_ref()!=Some(&tip),"withdrawn":packet.rule.is_none()}),
    )
}

fn apply(
    s: &MemoraService,
    endpoint: &str,
    group: &str,
    packet: Packet,
    tip: &str,
    now: i64,
) -> Result<Value> {
    let tx = s.connection().unchecked_transaction()?;
    let previous:Option<(i64,Option<i64>,String)>=tx.query_row(
        "SELECT version,revision,group_name FROM team_inbox WHERE project=? AND endpoint=? AND uid=?",
        params![s.project(),endpoint,packet.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
    if let Some((version, old, bound)) = previous {
        ensure!(
            version < packet.version && (bound == group || packet.rule.is_none()),
            "incoming rule is older, conflicting, or bound to a different group"
        );
        if let Some(old) = old {
            let state = if packet.rule.is_some() {
                "superseded"
            } else {
                "revoked"
            };
            tx.execute("UPDATE shared_revision SET state=? WHERE owner=? AND id=? AND state IN ('pending','active')",params![state,s.project(),old])?;
            tx.execute(
                "UPDATE shared_rule_grant SET withdrawn_at=? WHERE revision=? AND withdrawn_at IS NULL",
                params![now, old],
            )?;
        }
    }
    let mut conflict = false;
    let revision = if let Some(rule) = packet.rule {
        let scope = memora_memory::repository::recall_scope(&tx, s.project())?;
        conflict=tx.prepare(&format!("{scope} SELECT 1 FROM scoped WHERE status='active' AND topic=?3
            UNION ALL SELECT 1 FROM shared_revision WHERE owner=?1 AND topic=?3 AND state IN ('active','pending') AND body!=?4"))?
            .exists(params![s.project(),now,rule.topic,rule.body])?;
        tx.execute("INSERT INTO shared_revision(owner,topic,body,condition,group_name,state,created_at) VALUES(?,?,?,?,?,'pending',?)",
            params![s.project(),rule.topic,rule.body,rule.condition,group,now])?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO team_import VALUES(?,?,?)",
            params![id, packet.id, tip],
        )?;
        Some(id)
    } else {
        None
    };
    tx.execute("INSERT INTO team_inbox VALUES(?,?,?,?,?,?,?) ON CONFLICT(project,endpoint,uid) DO UPDATE SET version=excluded.version,tip=excluded.tip,revision=excluded.revision",
        params![s.project(),endpoint,packet.id,packet.version,tip,group,revision])?;
    tx.commit()?;
    Ok(
        json!({"stream":packet.id,"version":packet.version,"tip":tip,"pending":revision,"conflict":conflict,"withdrawn":revision.is_none()}),
    )
}

pub(super) fn run(s: &MemoraService, cmd: TeamCmd, now: i64) -> Result<Value> {
    let root = Path::new(s.project());
    match cmd {
        TeamCmd::Push { revision, remote } => {
            let remote = Remote::new(root, &remote, true)?;
            recover(s, &remote)?;
            push(s, &remote, revision, now, false)
        }
        TeamCmd::Retract { remote } => {
            let remote = Remote::new(root, &remote, true)?;
            recover(s, &remote)?;
            let mut stmt = s.connection().prepare(
                "SELECT r.id,r.state FROM team_sent t JOIN shared_revision r ON r.id=t.revision
                 WHERE r.owner=? AND t.endpoint=? AND t.version%2=0",
            )?;
            let sent = stmt
                .query_map(params![s.project(), remote.key()], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut results = Vec::new();
            for (id, state) in sent {
                if state != "active"
                    || !memora_memory::shared::supported(s.connection(), s.project(), id, now)?
                {
                    results.push(push(s, &remote, id, now, true)?);
                }
            }
            Ok(json!({"withdrawals":results}))
        }
        TeamCmd::Pull {
            remote,
            group,
            limit,
        } => {
            ensure!(
                (1..=256).contains(&limit)
                    && !group.is_empty()
                    && group.len() <= 64
                    && group.trim() == group
                    && !group.chars().any(char::is_control)
                    && !memora::sensitive(&group),
                "invalid batch size or local group"
            );
            let remote = Remote::new(root, &remote, false)?;
            let endpoint = remote.key();
            let mut changes = Vec::new();
            let mut more = false;
            for (uid, tip) in remote.tips()? {
                if s.connection()
                    .prepare_cached("SELECT 1 FROM team_stream WHERE uid=?")?
                    .exists([&uid])?
                {
                    continue;
                }
                let prior: Option<String> = s
                    .connection()
                    .query_row(
                        "SELECT tip FROM team_inbox WHERE project=? AND endpoint=? AND uid=?",
                        params![s.project(), endpoint, uid],
                        |r| r.get(0),
                    )
                    .optional()?;
                if prior.as_ref() == Some(&tip) {
                    continue;
                }
                if changes.len() == limit {
                    more = true;
                    break;
                }
                let packet = remote.pull(&uid, &tip, prior.as_deref())?;
                changes.push(apply(s, &endpoint, &group, packet, &tip, now)?);
            }
            Ok(json!({"changes":changes,"more":more}))
        }
    }
}
