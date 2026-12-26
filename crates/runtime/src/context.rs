//! The host selects data. No process gets a database handle or an arbitrary query.
pub use crate::chat::Attachment;
use crate::library::Library;
use anyhow::{Context, Result, ensure};
pub use memora_harness::chat::Scope;
use memora_memory::store::{GLOBAL, SCOPED};
use rusqlite::params;
impl Library {
    pub(crate) fn context(
        &self,
        project: i64,
        scope: Scope,
        question: &str,
        reference: Option<i64>,
        now: i64,
    ) -> Result<Attachment> {
        let mut a = Attachment::default();
        if let Some(id) = reference {
            let path = self.path(project)?;
            let text: String = self
                .db
                .query_row(
                    "SELECT content FROM supported_library WHERE id=? AND project=? AND sources>0 AND NOT missing_support",
                    params![id, path],
                    |r| r.get(0),
                )
                .context("引用不在此项目")?;
            ensure!(text.len() <= 12000, "引用太长，请先提炼摘要");
            a.text = format!("[#{id}] 手动引用（请核实适用性） {text}\n");
            a.ids.push(id);
            a.explicit = Some(id);
            return Ok(a);
        }
        let mut add = |id: i64, line: String| {
            if a.ids.len() < 8 && a.text.len() + line.len() <= 6000 {
                a.ids.push(id);
                a.text.push_str(&line)
            }
        };
        match scope {
            Scope::Off => {}
            Scope::Recall => {
                let path = self.path(project)?;
                if !question.chars().any(char::is_alphanumeric) {
                    return Ok(a);
                }
                let mut query = memora_context::ContextRequest::new(question, 6000);
                query.limit = Some(8);
                let engine = memora_context::ContextEngine::new(&self.db, &path);
                let mut conflicts = vec![];
                let mut context = engine
                    .inspect_with_filter(&query, now, |ids| {
                        crate::reconcile::guard(&self.db, &path, ids, now, &mut conflicts)
                    })?
                    .context;
                crate::reconcile::attach_notices(&mut context, &conflicts, query.budget);
                a.ids = context.selected;
                a.text = context.text;
            }
            Scope::Personal => {
                ensure!(project == 0, "请先进入全局视图");
                let mut stmt=self.db.prepare(&format!("{GLOBAL} SELECT id,content FROM scoped WHERE status='active' AND id IN (SELECT memory_id FROM personal_pin) ORDER BY valid_from DESC LIMIT 32"))?;
                let mut rows = stmt.query(params![0, now])?;
                while let Some(r) = rows.next()? {
                    let id = r.get(0)?;
                    add(id, format!("[#{id}] 个人收藏 {}\n", r.get::<_, String>(1)?))
                }
            }
            Scope::Timeline | Scope::Conflicts => {
                let path = self.path(project)?;
                let filter = if scope == Scope::Conflicts {
                    "WHERE s.status='pending' AND b.peer IS NOT NULL AND b.rank IS NOT NULL OR s.status='active' AND s.id IN (SELECT peer FROM brief_item JOIN scoped ON scoped.id=brief_item.id WHERE status='pending' AND rank IS NOT NULL) ORDER BY coalesce(min(s.id,b.peer),s.id)"
                } else {
                    "WHERE s.status IN ('active','revoked','superseded','rejected') ORDER BY (SELECT max(at) FROM audit WHERE memory_id=s.id) DESC"
                };
                let mut stmt=self.db.prepare(&format!("{SCOPED} SELECT s.id,s.status,s.content,s.replaces FROM scoped s JOIN brief_item b ON s.id=b.id {filter} LIMIT 8"))?;
                let mut rows = stmt.query(params![path, now])?;
                while let Some(r) = rows.next()? {
                    let id = r.get(0)?;
                    let prior = r
                        .get::<_, Option<i64>>(3)?
                        .map(|n| format!(" 前一版本 #{n}"))
                        .unwrap_or_default();
                    add(
                        id,
                        format!(
                            "[#{id}] 状态 {}{prior} {}\n",
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?
                        ),
                    )
                }
            }
        }
        if scope != Scope::Off && a.ids.is_empty() && a.text.is_empty() {
            a.text = "此范围没有找到匹配的记忆，请明确告知用户，不得编造项目事实。".into()
        }
        Ok(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::{Command, handle};
    use memora_context::{ContextEngine, ContextRequest};
    use memora_memory::{Kind, MemoryStore, Review};
    #[test]
    fn automatic_recall_and_pack_withhold_conflicting_text() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = MemoryStore::open(":memory:", dir.path())?;
        for content in ["Preserve payment retry keys", "Replace payment retry keys"] {
            let id = db.propose(
                "human",
                memora_memory::Proposal {
                    kind: Kind::Constraint,
                    topic: None,
                    content: content.into(),
                    valid_until: None,
                    replaces: None,
                },
                1,
            )?;
            db.review(id, Review::Approve, "human", 2)?;
        }
        let pack = handle(
            &mut db,
            Command::KnowledgePack {
                query: "payment retry".into(),
                mode: None,
                budget: Some(4096),
                include_candidates: false,
            },
            3,
        )?;
        assert_eq!(pack["memory_context"], serde_json::json!([]));
        assert!(
            pack["coverage"]["gaps"]
                .to_string()
                .contains("conflict #1 / #2")
        );
        let lab = handle(
            &mut db,
            Command::Lab {
                task: "payment retry".into(),
                budget: 4096,
                trial: vec![],
            },
            3,
        )?;
        for key in ["actual", "preview"] {
            assert_eq!(lab[key]["selected"], serde_json::json!([]));
            assert!(
                lab[key]["text"]
                    .as_str()
                    .unwrap()
                    .contains("conflict #1 / #2")
            );
        }
        let (db, path) = db.into_parts();
        let lib = Library::new(db, dir.path().into(), Some(&path))?;
        let attachment = lib.context(
            lib.initial.unwrap(),
            Scope::Recall,
            "payment retry",
            None,
            3,
        )?;
        assert!(attachment.ids.is_empty());
        assert!(attachment.text.contains("conflict #1 / #2"));
        assert!(!attachment.text.contains("payment retry keys"));
        Ok(())
    }

    #[test]
    fn recall_and_personal_pins_follow_current_visibility() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = MemoryStore::open(":memory:", dir.path())?;
        let mut ids = vec![];
        for text in [
            "数据库迁移需要回滚脚本",
            "数据库迁移必须验证回滚",
            "数据库迁移尚未确认",
        ] {
            let id = db.propose(
                "human",
                memora_memory::Proposal {
                    kind: Kind::Decision,
                    topic: None,
                    content: text.into(),
                    valid_until: Some(10),
                    replaces: None,
                },
                1,
            )?;
            db.connection().execute(
                "INSERT INTO recall_hint(memory_id,aliases) VALUES(?,'rollback')",
                [id],
            )?;
            ids.push(id);
        }
        for &id in &ids[..2] {
            db.review(id, Review::Approve, "human", 2)?;
        }
        handle(
            &mut db,
            Command::Feedback {
                id: ids[0],
                value: 1,
            },
            3,
        )?;
        let expected = &ids[..2];
        assert_eq!(
            ContextEngine::for_store(&db)
                .recall(&ContextRequest::new("rollback", 6000), 3)?
                .selected,
            expected
        );
        handle(
            &mut db,
            Command::Pin {
                id: ids[0],
                pinned: true,
            },
            3,
        )?;
        assert!(
            handle(
                &mut db,
                Command::Pin {
                    id: ids[2],
                    pinned: true
                },
                3
            )
            .is_err()
        );
        let (db, path) = db.into_parts();
        let lib = Library::new(db, dir.path().into(), Some(&path))?;
        let id = lib.initial.unwrap();
        assert_eq!(
            lib.context(id, Scope::Recall, "rollback", None, 3)?.ids,
            expected
        );
        assert_eq!(lib.context(0, Scope::Personal, "", None, 3)?.ids, [ids[0]]);
        assert!(lib.context(id, Scope::Personal, "", None, 3).is_err());
        let other = tempfile::tempdir()?;
        let project = lib.open(other.path().to_str().unwrap())?;
        assert!(
            lib.context(project, Scope::Recall, "rollback", None, 3)?
                .ids
                .is_empty()
        );
        assert!(
            lib.context(project, Scope::Off, "", Some(ids[0]), 3)
                .is_err()
        );
        assert!(
            lib.context(0, Scope::Personal, "", None, 10)?
                .ids
                .is_empty()
        );
        assert!(
            lib.context(id, Scope::Recall, "rollback", None, 10)?
                .ids
                .is_empty()
        );
        Ok(())
    }
}
