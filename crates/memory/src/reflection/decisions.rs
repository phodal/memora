//! Match a reviewed decision before allocating new summary identities.
use super::*;
use rusqlite::Transaction;

struct Previous {
    id: i64,
    peer: Option<i64>,
    body: String,
    state: String,
    sources: BTreeSet<i64>,
    topic: Option<String>,
}
impl Previous {
    fn matches(&self, c: &Claim) -> bool {
        self.body == c.content || self.id == c.comparison.same
    }
    fn side(&self, c: &Claim) -> bool {
        self.sources == c.sources.iter().copied().collect()
    }
}

pub(super) struct Decisions(Vec<Previous>);
impl Decisions {
    pub(super) fn load(tx: &Transaction<'_>, project: &str, now: i64) -> Result<Self> {
        let mut stmt=tx.prepare(&format!("{} SELECT m.id,b.peer,m.content,m.status,m.topic FROM scoped m JOIN brief_item b ON b.id=m.id WHERE m.status!='stale' ORDER BY m.status='active' DESC,m.id DESC",crate::store::SCOPED))?;
        let mut support = tx.prepare("SELECT observation FROM library_support WHERE summary=?")?;
        let rows = stmt
            .query_map(params![project, now], |r| {
                let id = r.get(0)?;
                Ok(Previous {
                    id,
                    peer: r.get(1)?,
                    body: r.get(2)?,
                    state: r.get(3)?,
                    topic: r.get(4)?,
                    sources: support
                        .query_map([id], |r| r.get(0))?
                        .collect::<rusqlite::Result<_>>()?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self(rows))
    }
    // A disjoint pair of evidence sets identifies the same question even if the
    // reducer reverses the alternatives or rewrites both labels.
    pub(super) fn retained(&self, n: &Note) -> Option<Vec<i64>> {
        let a = &n.claim;
        if let Some((b, _)) = &n.alternative {
            let distinct = !a.sources.iter().any(|id| b.sources.contains(id));
            for old in &self.0 {
                let Some(other) = self
                    .0
                    .iter()
                    .find(|p| Some(p.id) == old.peer && p.peer == Some(old.id))
                else {
                    continue;
                };
                if (distinct && old.side(a) && other.side(b))
                    || (old.matches(a) && other.matches(b) && old.side(a) && other.side(b))
                {
                    return Some(vec![old.id, other.id]);
                }
            }
        } else if let Some(old) = self.0.iter().find(|p| p.matches(a) && p.side(a)) {
            let mut ids = vec![old.id];
            if let Some(id) = old.peer {
                ids.push(id)
            }
            return Some(ids);
        }
        None
    }
    pub(super) fn same(&self, id: i64, c: &Claim) -> bool {
        self.0.iter().any(|p| p.id == id && p.matches(c))
    }
    pub(super) fn active(&self, n: &Note) -> Option<(i64, String)> {
        self.0
            .iter()
            .find(|p| {
                p.state == "active"
                    && (p.matches(&n.claim)
                        || p.id == n.claim.comparison.opposite
                        || n.alternative
                            .as_ref()
                            .is_some_and(|(b, _)| p.matches(b) || p.id == b.comparison.opposite))
            })
            .map(|p| {
                (
                    p.id,
                    p.topic.clone().unwrap_or_else(|| format!("brief/{}", p.id)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Review, State};
    #[test]
    fn repeat_decisions_and_explicit_supersession() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("AGENTS.md"),
            "production uses alpha\nproduction uses beta\nproduction now moves to gamma\n",
        )?;
        let mut db = MemoryStore::open(":memory:", dir.path())?;
        db.scan(dir.path(), false, 1)?;
        let rule = |s: &str, id| Claim {
            title: s.into(),
            content: s.into(),
            kind: Kind::Decision,
            sources: vec![id],
            comparison: Default::default(),
        };
        let a = db.search(Some("alpha"), None, 1, 1)?[0].id;
        let b = db.search(Some("beta"), None, 1, 1)?[0].id;
        let c = db.search(Some("gamma"), None, 1, 1)?[0].id;
        let publish = |db: &mut MemoryStore, x, y, at| {
            db.publish_brief(
                "test",
                vec![Note {
                    claim: x,
                    alternative: Some((y, "which?".into())),
                }],
                at,
                &mut Report::default(),
            )
        };
        publish(&mut db, rule("use alpha", a), rule("use beta", b), 2)?;
        let old = db.inbox(5, 2)?[0].id;
        db.review(old, Review::Approve, "human", 3)?;
        publish(
            &mut db,
            rule("beta in production", b),
            rule("alpha in production", a),
            4,
        )?;
        assert!(db.inbox(5, 4)?.is_empty());
        assert_eq!(active_ids(&db, "alpha beta", 4)?, [old]);
        let mut change = rule("use gamma", c);
        change.comparison.opposite = old;
        db.publish_brief(
            "test",
            vec![Note {
                claim: change,
                alternative: None,
            }],
            5,
            &mut Report::default(),
        )?;
        let next = db.inbox(5, 5)?[0].clone();
        assert_eq!(next.replaces, Some(old));
        assert_eq!(next.topic, db.explain(old, 5)?.memory.topic);
        assert!(db.adopt(vec![next.id], 5).is_err());
        assert_eq!(active_ids(&db, "alpha gamma", 5)?, [old]);
        db.review(next.id, Review::Approve, "human", 6)?;
        let previous = db.explain(old, 6)?;
        assert_eq!(previous.memory.state, State::Superseded);
        assert_eq!(previous.memory.valid_until, Some(6));
        assert_eq!(previous.successors, [next.id]);
        assert_eq!(active_ids(&db, "alpha beta gamma", 6)?, [next.id]);
        Ok(())
    }
}
