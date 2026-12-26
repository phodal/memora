//! Count independent live sources, never message frequency or model votes.
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct Strength {
    pub explicit: usize,
    pub observations: usize,
    pub indirect: usize,
}

// Directives and corrections carry a stronger signal than an ordinary
// question. This is a ranking heuristic and never a review decision.
fn feedback(content: &str) -> bool {
    let text = content.trim().to_ascii_lowercase();
    if text.ends_with(['?', '？']) {
        return false;
    }
    [
        "必须",
        "禁止",
        "请用",
        "请使用",
        "请不要",
        "不要",
        "务必",
        "改成",
        "应该",
        "请改",
        "约定",
        "不允许",
        "避免",
        "以后",
        "始终",
        "只用",
        "保留",
    ]
    .iter()
    .any(|word| text.contains(word))
        || [
            "must", "never", "always", "prefer", "avoid", "instead", "should",
        ]
        .iter()
        .any(|word| {
            text.split(|c: char| !c.is_ascii_alphabetic())
                .any(|token| token == *word)
        })
        || ["please ", "do not ", "don't ", "use ", "keep ", "stop "]
            .iter()
            .any(|prefix| text.starts_with(prefix))
}

impl Strength {
    /// Bounded ranking evidence. Eligibility still comes from SCOPED.
    pub fn bonus(&self) -> i32 {
        if self.explicit > 0 {
            200
        } else if self.observations >= 2 {
            100 + 10 * self.observations.min(5) as i32
        } else {
            0
        }
    }

    pub fn load(db: &Connection, project: &str, id: i64) -> Result<Self> {
        let mut stmt = db.prepare_cached(
            "SELECT e.agent,e.path,e.position,e.role,m.content
             FROM support_evidence e JOIN library_memory m ON m.id=e.memory_id
             WHERE m.project=?1 AND e.live AND m.state IN ('active','pending','source')
             AND e.owner=?2 AND EXISTS (SELECT 1 FROM library_memory WHERE id=?2 AND project=?1)",
        )?;
        let mut rows = stmt.query(params![project, id])?;
        let mut explicit = BTreeSet::new();
        let mut observed = BTreeSet::new();
        let mut indirect = BTreeSet::new();
        while let Some(row) = rows.next()? {
            let agent: String = row.get(0)?;
            let path: String = row.get(1)?;
            let position: String = row.get(2)?;
            let role: String = row.get(3)?;
            // Several OpenCode sessions share the same database file.
            let session = if agent == "opencode" {
                position.split(':').next().unwrap_or("")
            } else {
                ""
            };
            let key = (path, session.to_owned());
            match role.as_str() {
                "user" | "document" if feedback(row.get_ref(4)?.as_str()?) => {
                    explicit.insert(key);
                }
                "assistant" => {
                    observed.insert(key);
                }
                _ => {
                    indirect.insert(key);
                }
            }
        }
        Ok(Self {
            explicit: explicit.len(),
            observations: observed.difference(&explicit).count(),
            indirect: indirect
                .iter()
                .filter(|key| !explicit.contains(*key) && !observed.contains(*key))
                .count(),
        })
    }
}
