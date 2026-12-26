//! Only the local workbench can grant delivery. No corresponding MCP tools.
use super::*;
use crate::Channel;

fn safe(s: &str) -> bool {
    let lower = s.to_lowercase();
    !s.trim().is_empty()
        && s.chars().count() <= 160
        && !s.chars().any(char::is_control)
        && !s.contains(['@', '/', '\\', '`', '<', '>', '='])
        && !memora_storage::sensitive(s)
        && ![
            "token", "secret", "password", "api key", "api_key", "密码", "密钥",
        ]
        .iter()
        .any(|t| lower.contains(t))
}

pub(super) fn list(db: &Connection, items: &[Pattern]) -> Result<Vec<Value>> {
    let mut q = db.prepare(
        "SELECT p.fingerprint,g.target,g.channel,g.trigger_text,g.summary,g.reference,
          (SELECT count(*) FROM shared_receipt WHERE grant_id=g.id), coalesce(opt.semantic,0),
          coalesce(nullif(opt.topic,''),g.trigger_text), g.member IS NOT NULL
         FROM shared_grant g JOIN pattern_review p ON p.id=g.review
         LEFT JOIN shared_policy opt ON opt.grant_id=g.id WHERE g.revoked IS NULL ORDER BY g.id",
    )?;
    let rows = q.query_map([], |r| {
        Ok(json!({
            "key":r.get::<_,String>(0)?, "target":r.get::<_,String>(1)?,
            "channel":r.get::<_,String>(2)?, "condition":r.get::<_,String>(3)?,
            "summary":r.get::<_,String>(4)?, "reference":r.get::<_,String>(5)?,
            "deliveries":r.get::<_,i64>(6)?, "semantic":r.get::<_,bool>(7)?,
            "topic":r.get::<_,String>(8)?, "grouped":r.get::<_,bool>(9)?
        }))
    })?;
    let mut rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    rows.retain(|r| items.iter().any(|i| r["key"] == i.key));
    // Potential conflicts are local-only. Never persist the agent's task.
    let mut topics = BTreeMap::<_, crate::shared::Decision>::new();
    let bucket = |r: &Value| {
        (
            r["target"].as_str().unwrap().to_owned(),
            r["channel"].as_str().unwrap().to_owned(),
            r["topic"].as_str().unwrap_or_default().to_lowercase(),
        )
    };
    let suspended = |r: &Value| {
        items
            .iter()
            .any(|i| r["key"] == i.key && i.state == "suspended")
    };
    for r in rows.iter().filter(|r| !suspended(r)) {
        topics
            .entry(bucket(r))
            .or_default()
            .consider(r["grouped"] == true, r["summary"].as_str().unwrap());
    }
    for r in rows.iter_mut().filter(|r| !suspended(r)) {
        let decision = &topics[&bucket(r)];
        r["overridden"] = json!(decision.overridden(r["grouped"] == true));
        r["conflict"] = json!(decision.disputed());
        if decision.disputed() {
            r["conflicting_summary"] = json!(decision.compare_with(r["summary"].as_str().unwrap()));
        }
    }
    Ok(rows)
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    key: String,
    target: String,
    channel: Channel,
    condition: String,
    summary: String,
    #[serde(default)]
    semantic: bool,
    #[serde(default)]
    topic: String,
}
impl Workbench {
    pub(crate) fn grant_shared(&mut self, g: Grant, now: i64) -> Result<Value> {
        let db = &mut self.library.db;
        catalog::ensure_schema(db)?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(crate::shared::SCHEMA)?;
        let condition = g.condition.trim();
        let summary = g.summary.trim();
        let topic = g.topic.trim();
        ensure!(
            safe(condition)
                && (2..=64).contains(&condition.chars().count())
                && condition.chars().filter(|c| c.is_alphanumeric()).count() >= 2
                && safe(summary)
                && (topic.is_empty() || (topic.chars().count() <= 64 && safe(topic))),
            "请填写明确的任务关键词和脱敏摘要，不含路径、凭据或账号"
        );
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = saved(&tx, now)?
            .into_iter()
            .find(|i| i.key == g.key)
            .ok_or_else(|| anyhow::anyhow!("记忆已失效"))?;
        ensure!(
            scope::projects(&tx)?.contains(&g.target),
            "目标须为已登记项目"
        );
        let member = if item.group.is_some() {
            let (rev, active): (i64, bool) = tx.query_row(
                "SELECT revision,member FROM pattern_member WHERE fingerprint=? AND project=? ORDER BY revision DESC LIMIT 1",
                params![g.key, g.target],
                |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional()?.ok_or_else(|| anyhow::anyhow!("目标不是组成员"))?;
            ensure!(active, "目标已退出项目组");
            Some(rev)
        } else {
            None
        };
        for e in &item.evidence {
            ensure!(
                !summary.contains(&e.quote) && !condition.contains(&e.quote),
                "请改写为可共享的摘要，不直接引用会话原文"
            );
            if let Some(name) = e
                .repository
                .file_name()
                .and_then(|s| s.to_str())
                .filter(|n| n.chars().count() >= 3)
            {
                ensure!(
                    !summary.to_lowercase().contains(&name.to_lowercase())
                        && !condition.to_lowercase().contains(&name.to_lowercase()),
                    "请移除来源项目名"
                );
            }
        }
        ensure!(
            !tx.prepare(
                "SELECT 1 FROM shared_grant g JOIN pattern_review p ON g.review=p.id
             WHERE p.fingerprint=? AND g.target=? AND g.channel=? AND g.revoked IS NULL",
            )?
            .exists(params![g.key, g.target, g.channel.name()])?,
            "请先撤销同一目标和渠道的旧授权"
        );
        tx.execute("INSERT INTO shared_grant(review,target,channel,trigger_text,summary,reference,member,created)
            SELECT max(id),?2,?3,?4,?5,lower(hex(randomblob(12))),?6,?7 FROM pattern_review WHERE fingerprint=?1",
            params![g.key,g.target,g.channel.name(),condition,summary,member,now])?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO shared_policy(grant_id,semantic,topic) VALUES(?,?,?)",
            params![id, g.semantic, topic],
        )?;
        for e in &item.evidence {
            tx.execute(
                "INSERT INTO shared_support VALUES(?,?,?,?,?,?)",
                params![
                    id,
                    e.memory,
                    e.occurrence,
                    e.version,
                    e.repository.to_str(),
                    e.session
                ],
            )?;
        }
        tx.commit()?;
        if g.semantic {
            self.prewarm.schedule(db, id, g.target, g.channel);
        }
        self.saved_patterns(None, now)
    }
    pub(crate) fn ungrant_shared(&mut self, reference: String, now: i64) -> Result<Value> {
        ensure!(
            self.library.db.execute(
                "UPDATE shared_grant SET revoked=? WHERE reference=? AND revoked IS NULL",
                params![now, reference]
            )? == 1,
            "授权已变化，请刷新"
        );
        self.saved_patterns(None, now)
    }
}
