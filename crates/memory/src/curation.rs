//! Materialize approved, automatically derived selections for recall only.
//! Human-authored rules, pins and the underlying library are never changed.
use crate::{MemoryStore, Strength, store::SCOPED};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::BTreeMap;

// Explicitly require a distillation marker or a model brief. A pin retains
// the original scope and exempts the item from this project's quota.
const AUTOMATIC:&str="m.id NOT IN (SELECT memory_id FROM personal_pin)
    AND (EXISTS (SELECT 1 FROM evidence e WHERE e.memory_id=m.id AND e.agent='distill' AND e.role='pattern' AND e.live)
        OR (EXISTS(SELECT 1 FROM brief_item b WHERE b.id=m.id)
          AND NOT EXISTS(SELECT 1 FROM audit a WHERE a.memory_id=m.id AND a.action='proposed' AND a.actor IN ('local','chat'))))";

pub(crate) fn scope(db: &Connection, project: &str) -> Result<String> {
    if !db
        .prepare_cached("SELECT 1 FROM curation_policy WHERE project=?")?
        .exists([project])?
    {
        return Ok(SCOPED.into());
    }
    Ok(format!("WITH scoped AS ({SCOPED} SELECT * FROM scoped m WHERE status!='active' OR NOT ({AUTOMATIC})
        OR id IN (SELECT memory_id FROM curation_selection WHERE project=?1)) "))
}

#[derive(Serialize)]
pub struct Pick {
    id: i64,
    topic: String,
    quality: i64,
    exception: bool,
    reason: &'static str,
}

#[derive(Serialize)]
pub struct Curation {
    capacity: usize,
    per_topic: usize,
    applied: bool,
    pub selected: usize,
    pub candidates: Vec<Pick>,
}

fn conditional(s: &str) -> bool {
    let lower = format!(" {} ", s.to_lowercase());
    [
        " if ",
        " only ",
        " unless ",
        " except ",
        " otherwise ",
        "除非",
        "仅当",
        "只有",
        "例外",
        "如果",
        "否则",
        "但",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

fn policy(db: &Connection, project: &str) -> Result<Option<(usize, usize)>> {
    Ok(db
        .query_row(
            "SELECT capacity,per_topic FROM curation_policy WHERE project=?",
            [project],
            |row| {
                Ok((
                    row.get::<_, u32>(0)? as usize,
                    row.get::<_, u32>(1)? as usize,
                ))
            },
        )
        .optional()?)
}

impl MemoryStore {
    pub fn reset_curation(&self) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM curation_selection WHERE project=?",
            [&self.project],
        )?;
        tx.execute(
            "DELETE FROM curation_policy WHERE project=?",
            [&self.project],
        )?;
        Ok(tx.commit()?)
    }

    pub fn refresh_curation(&self, now: i64) -> Result<Option<Curation>> {
        if policy(&self.db, &self.project)?.is_some() {
            Ok(Some(self.curate(None, None, true, now)?))
        } else {
            Ok(None)
        }
    }

    pub fn curate(
        &self,
        capacity: Option<usize>,
        per_topic: Option<usize>,
        apply: bool,
        now: i64,
    ) -> Result<Curation> {
        let tx = self.db.unchecked_transaction()?;
        let saved = policy(&tx, &self.project)?.unwrap_or((96, 2));
        let capacity = capacity.unwrap_or(saved.0);
        let per_topic = per_topic.unwrap_or(saved.1);
        ensure!(
            capacity <= 10000 && (1..=100).contains(&per_topic),
            "expected capacity 0..10000 and per-topic 1..100"
        );
        let mut candidates = Vec::new();
        {
            let mut stmt=tx.prepare(&format!("{SCOPED} SELECT m.id,m.content,
              coalesce((SELECT min(path) FROM memory_locus WHERE memory_id=m.id),
              nullif(m.topic,''),nullif(lower(b.title),''), 'record-'||m.id),
              coalesce(h.feedback,0),coalesce(l.demotion,0),
              (SELECT count(DISTINCT path) FROM evidence WHERE memory_id=m.id AND role='checkpoint' AND live)
              FROM scoped m LEFT JOIN brief_item b ON b.id=m.id LEFT JOIN recall_hint h ON h.memory_id=m.id
              LEFT JOIN memory_lifecycle l ON l.memory_id=m.id WHERE m.status='active' AND {AUTOMATIC}"))?;
            let mut rows = stmt.query(params![self.project, now])?;
            while let Some(row) = rows.next()? {
                let id = row.get(0)?;
                let strength = Strength::load(&tx, &self.project, id)?;
                let quality = i64::from(strength.bonus()) + row.get::<_, i64>(3)? * 200
                    - row.get::<_, i64>(4)?
                    + 10 * row.get::<_, i64>(5)?.min(5);
                candidates.push(Pick {
                    id,
                    topic: row.get(2)?,
                    quality,
                    exception: conditional(row.get_ref(1)?.as_str()?),
                    reason: "capacity",
                });
            }
        }
        // Protect one exception per topic, then favor stronger independent
        // evidence. Ties go to the latest record, not the most verbose one.
        candidates.sort_by_key(|item| std::cmp::Reverse((item.exception, item.quality, item.id)));
        let mut counts = BTreeMap::new();
        let mut selected = 0;
        if apply {
            tx.execute("INSERT INTO curation_policy VALUES(?,?,?,?) ON CONFLICT(project) DO UPDATE SET capacity=excluded.capacity,per_topic=excluded.per_topic,refreshed_at=excluded.refreshed_at",params![self.project,capacity as i64,per_topic as i64,now])?;
            tx.execute(
                "DELETE FROM curation_selection WHERE project=?",
                [&self.project],
            )?;
        }
        for item in &mut candidates {
            let count = counts
                .entry((item.topic.clone(), item.exception))
                .or_insert(0usize);
            if *count >= if item.exception { 1 } else { per_topic } {
                item.reason = "topic_limit";
                continue;
            }
            if selected >= capacity {
                continue;
            }
            *count += 1;
            selected += 1;
            item.reason = "selected";
            if apply {
                tx.execute(
                    "INSERT INTO curation_selection VALUES(?,?)",
                    params![self.project, item.id],
                )?;
            }
        }
        tx.commit()?;
        Ok(Curation {
            capacity,
            per_topic,
            applied: apply,
            selected,
            candidates,
        })
    }
}
