//! The host selects data. No process gets a database handle or an arbitrary query.
pub use crate::chat::Attachment;
use crate::library::Library;
use anyhow::{Context, Result, ensure};
use memora_harness::chat::Retrieval;
pub use memora_harness::chat::Scope;
use memora_memory::store::{GLOBAL, SCOPED};
use rusqlite::params;

// Match short phrases within unspaced Han questions only after exact retrieval
// misses. Keep the original conflict, freshness and workspace checks.
fn han_terms(question: &str) -> String {
    let mut terms = Vec::new();
    for run in question.split(|c| !('㐀'..='鿿').contains(&c)) {
        let mut prev = None;
        for c in run.chars() {
            if let Some(p) = prev {
                let pair = format!("{p}{c}");
                if !matches!(
                    pair.as_str(),
                    "项目"
                        | "怎么"
                        | "这个"
                        | "应该"
                        | "什么"
                        | "如何"
                        | "需要"
                        | "我们"
                        | "可以"
                        | "哪些"
                        | "使用"
                        | "请问"
                        | "一个"
                ) && !terms.contains(&pair)
                {
                    terms.push(pair);
                    if terms.len() == 32 {
                        return terms.join(" ");
                    }
                }
            }
            prev = Some(c);
        }
    }
    terms.join(" ")
}
impl Library {
    #[cfg(test)]
    fn context(
        &self,
        project: i64,
        scope: Scope,
        question: &str,
        reference: Option<i64>,
        now: i64,
    ) -> Result<Attachment> {
        self.chat_context(project, scope, question, reference, None, now)
    }
    pub(crate) fn chat_context(
        &self,
        project: i64,
        scope: Scope,
        question: &str,
        reference: Option<i64>,
        options: Option<&Retrieval>,
        now: i64,
    ) -> Result<Attachment> {
        ensure!(
            options.is_none() || (scope == Scope::Recall && reference.is_none() && project != 0),
            "仅项目自动检索可配置来源"
        );
        let mut a = Attachment::default();
        if let Some(id) = reference {
            let path = self.path(project)?;
            let text: String = self
                .db
                .query_row(
                    &format!("{SCOPED} SELECT content FROM scoped WHERE id=?3 AND status='active'"),
                    params![path, now, id],
                    |r| r.get(0),
                )
                .context("请重新选择此项目中已采纳且有效的记忆")?;
            ensure!(
                crate::reconcile::guard(&self.db, &path, &[id], now, &mut vec![])?.is_empty(),
                "这条记忆已失效或有冲突，请先核对"
            );
            ensure!(text.len() <= 12000, "引用太长，请先提炼摘要");
            a.text = format!("[#{id}] 已采纳（手动引用） {text}\n");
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
                let defaults = Retrieval::default();
                let config = options.unwrap_or(&defaults);
                ensure!(
                    (1024..=32768).contains(&config.budget),
                    "请选择 1024 到 32768 字节的检索预算"
                );
                ensure!(
                    matches!(config.intent.as_str(), "auto" | "what" | "should" | "why"),
                    "未知检索意图"
                );
                if config.sources != ["approved_memory"] {
                    let sources = config
                        .sources
                        .iter()
                        .map(|s| crate::ContextInput::parse(s))
                        .collect::<Result<Vec<_>>>()?;
                    ensure!(!sources.is_empty(), "请至少选择一个来源");
                    ensure!(
                        memora_code::GitRepo::optional(&path)?.is_some(),
                        "此目录没有 Git 仓库，请只选项目记忆"
                    );
                    let db = self
                        .db
                        .path()
                        .filter(|p| !p.is_empty())
                        .context("需要本地数据库")?;
                    let service = crate::MemoraService::open(db, &path)?;
                    ensure!(service.project() == path, "项目路径已变更，请重新选择项目");
                    let result = service.preview_task(
                        crate::TaskRequest {
                            query: question,
                            intent: &config.intent,
                            budget: config.budget,
                            sessions: false,
                            semantic: false,
                            workspace: "default",
                        },
                        crate::TaskEvidenceOptions {
                            sources: &sources,
                            expected_head: None,
                            review_base: None,
                        },
                        now,
                        None,
                    )?;
                    a = result.chat_attachment()?;
                } else if question.chars().any(char::is_alphanumeric) {
                    let recall = |q: &str| {
                        let mut query = memora_context::ContextRequest::new(q, config.budget);
                        query.limit = Some(8);
                        crate::reconcile::guarded_recall(&self.db, &path, &query, now).map(|r| r.0)
                    };
                    let mut context = recall(question)?;
                    if context.text.is_empty() && context.conflicts.is_empty() {
                        let terms = han_terms(question);
                        if !terms.is_empty() && terms != question {
                            context = recall(&terms)?;
                        }
                    }
                    a.ids = context.selected;
                    a.text = context.text;
                }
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
    #[test]
    fn chat_checks_project_approval_and_visibility_at_send_time() -> Result<()> {
        let root = tempfile::tempdir()?;
        let mut db = MemoryStore::open(":memory:", root.path())?;
        let id = db.propose(
            "human",
            memora_memory::Proposal {
                kind: Kind::Decision,
                topic: None,
                content: "统一用 pnpm 管理依赖。".into(),
                valid_until: Some(10),
                replaces: None,
            },
            1,
        )?;
        let (conn, path) = db.into_parts();
        let lib = Library::new(conn, root.path().into(), Some(&path))?;
        let project = lib.initial.unwrap();
        let manual = |now| lib.context(project, Scope::Off, "", Some(id), now);
        assert!(manual(2).is_err());
        lib.db.execute(
            "UPDATE memory SET valid_from=2,state='active' WHERE id=?",
            [id],
        )?;
        assert_eq!(manual(3)?.ids, [id]);
        let ask = |opts: &Retrieval| {
            lib.chat_context(
                project,
                Scope::Recall,
                "这个项目应该怎么安装依赖？",
                None,
                Some(opts),
                3,
            )
        };
        let mut opts = Retrieval::default();
        assert_eq!(ask(&opts)?.ids, [id]);
        opts.budget = 512;
        assert!(ask(&opts).is_err());
        opts.budget = 4096;
        opts.sources = vec!["code".into()];
        assert!(ask(&opts).unwrap_err().to_string().contains("Git"));
        assert!(manual(10).is_err());
        lib.db
            .execute("UPDATE memory SET state='revoked' WHERE id=?", [id])?;
        assert!(manual(4).is_err());
        assert!(ask(&Retrieval::default())?.ids.is_empty());
        Ok(())
    }
}
