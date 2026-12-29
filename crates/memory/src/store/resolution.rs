use super::*;
use rusqlite::TransactionBehavior;

impl MemoryStore {
    /// The CLI verifies the evidence outside the writer lock. Reject concurrent
    /// commits, then apply the decision and its receipt in one transaction.
    pub fn confirm_suggestion(
        &self,
        id: i64,
        digest: &str,
        data_version: i64,
        now: i64,
    ) -> Result<Option<i64>> {
        let tx = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)?;
        ensure!(
            tx.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))? == data_version,
            "evidence changed during confirmation"
        );
        let (pair,target,raw):(i64,i64,String)=tx.query_row(
            "SELECT s.pair,s.target,s.advice FROM comparison_suggestion s JOIN memory_comparison c ON c.id=s.pair AND s.project=c.project
             WHERE s.project=? AND s.id=? AND s.digest=? AND s.state='pending' AND c.state='pending' AND s.target IN (c.lhs,c.rhs)",
            params![self.project,id,digest],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let old = get(&tx, &self.project, target, now)?;
        ensure!(old.state == State::Active, "target no longer active");
        let advice: serde_json::Value = serde_json::from_str(&raw)?;
        let actor = "local";
        let result = match advice["action"].as_str() {
            Some("retain_both") => None,
            Some("review_retirement") => {
                decide(&tx, &self.project, target, Review::Revoke, actor, now)?;
                Some(target)
            }
            Some("review_revision") => {
                let content = advice["revision"]
                    .as_str()
                    .context("missing revision")?
                    .to_owned();
                ensure!(content != old.content, "revision is unchanged");
                let proposal = Proposal {
                    content,
                    kind: old.kind,
                    topic: old.topic,
                    valid_until: old.valid_until,
                    replaces: Some(target),
                };
                proposal.validate(now)?;
                let new = insert(
                    &tx,
                    &self.project,
                    &proposal,
                    now,
                    actor,
                    &format!("resolution:{id}"),
                )?;
                let key: Option<String> = tx
                    .query_row(
                        "SELECT repository_key FROM repository_memory WHERE memory_id=?",
                        [target],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(key) = key {
                    ensure!(
                        crate::repository::identity(&self.project).as_ref() == Some(&key),
                        "repository identity changed"
                    );
                    tx.execute(
                        "INSERT INTO repository_memory VALUES(?,?)",
                        params![new, key],
                    )?;
                }
                tx.execute(
                    "INSERT INTO evidence VALUES(?,?,'proposal',?,'author',NULL,?,1)",
                    params![
                        new,
                        actor,
                        new.to_string(),
                        blake3::hash(proposal.content.as_bytes()).to_hex().as_str()
                    ],
                )?;
                tx.execute("INSERT INTO memory_locus SELECT ?,path,stable_id,symbol_name,body_hash,file_digest,signature FROM memory_locus WHERE memory_id=?",params![new,target])?;
                // Preserve the original confirmation receipt after its parent
                // locus exists. Manual anchors have no provenance row to copy.
                tx.execute(
                    "INSERT INTO memory_dependency
                     (memory_id,path,stable_id,symbol_name,origin,relation,actor,revision,confirmed_at)
                     SELECT ?,path,stable_id,symbol_name,origin,relation,actor,revision,confirmed_at
                     FROM memory_dependency WHERE memory_id=?",
                    params![new, target],
                )?;
                decide(&tx, &self.project, new, Review::Approve, actor, now)?;
                Some(new)
            }
            _ => anyhow::bail!("not an actionable suggestion"),
        };
        tx.execute("UPDATE comparison_suggestion SET state=CASE WHEN id=? THEN 'approved' ELSE 'stale' END,decided_at=?,result=CASE WHEN id=? THEN ? END WHERE pair=? AND state='pending'",params![id,now,id,result,pair])?;
        tx.execute(
            "UPDATE memory_comparison SET state=?,updated_at=? WHERE id=?",
            params![
                if result.is_none() {
                    "dismissed"
                } else {
                    "resolved"
                },
                now,
                pair
            ],
        )?;
        tx.execute(
            "INSERT INTO audit VALUES(?,?,?,?)",
            params![target, now, actor, format!("comparison:approved:{id}")],
        )?;
        tx.commit()?;
        Ok(result)
    }
}
