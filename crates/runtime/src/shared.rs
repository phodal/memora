//! Shared delivery is opt-in per approved revision, exact target and host
//! channel. Nothing in the task or MCP arguments selects a wider scope.
use crate::MemoraService;
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Copy, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Cli,
    Mcp,
    Hook,
}
impl Channel {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::Mcp => "mcp",
            Self::Hook => "hook",
        }
    }
}

#[cfg(feature = "workbench")]
pub(crate) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS shared_grant(
 id INTEGER PRIMARY KEY, review INTEGER NOT NULL REFERENCES pattern_review(id),
 target TEXT NOT NULL, channel TEXT NOT NULL, trigger_text TEXT NOT NULL, summary TEXT NOT NULL,
 reference TEXT NOT NULL UNIQUE, member INTEGER, created INTEGER NOT NULL, revoked INTEGER);
CREATE INDEX IF NOT EXISTS shared_target ON shared_grant(target,channel) WHERE revoked IS NULL;
CREATE UNIQUE INDEX IF NOT EXISTS shared_once ON shared_grant(review,target,channel) WHERE revoked IS NULL;
CREATE TABLE IF NOT EXISTS shared_support(
 grant_id INTEGER NOT NULL REFERENCES shared_grant, memory_id INTEGER NOT NULL, occurrence INTEGER NOT NULL,
 approved INTEGER NOT NULL, repository TEXT NOT NULL, session TEXT NOT NULL, PRIMARY KEY(grant_id,memory_id));
CREATE INDEX IF NOT EXISTS shared_support_turn ON shared_support(occurrence);
CREATE TABLE IF NOT EXISTS shared_receipt(grant_id INTEGER NOT NULL REFERENCES shared_grant, at INTEGER NOT NULL, surface TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS shared_receipts ON shared_receipt(grant_id);
CREATE TRIGGER IF NOT EXISTS shared_lost_source AFTER UPDATE OF live ON source_record
 WHEN old.live AND NOT new.live BEGIN
 UPDATE shared_grant SET revoked=unixepoch() WHERE revoked IS NULL AND id IN
 (SELECT grant_id FROM shared_support WHERE occurrence=old.occurrence);
 END;
CREATE TRIGGER IF NOT EXISTS shared_lost_memory AFTER UPDATE OF state ON memory
 WHEN old.state='active' AND new.state!='active' BEGIN
 UPDATE shared_grant SET revoked=unixepoch() WHERE revoked IS NULL AND id IN
 (SELECT grant_id FROM shared_support WHERE memory_id=old.id);
 END;
CREATE TRIGGER IF NOT EXISTS shared_edited_memory AFTER UPDATE OF content,kind,valid_from ON memory
 WHEN old.content!=new.content OR old.kind!=new.kind OR old.valid_from IS NOT new.valid_from BEGIN
 UPDATE shared_grant SET revoked=unixepoch() WHERE revoked IS NULL AND id IN
 (SELECT grant_id FROM shared_support WHERE memory_id=old.id);
 END;
CREATE TRIGGER IF NOT EXISTS shared_member_removed AFTER INSERT ON pattern_member WHEN NOT new.member BEGIN
 UPDATE shared_grant SET revoked=new.at WHERE revoked IS NULL AND target=new.project
 AND review IN (SELECT id FROM pattern_review WHERE fingerprint=new.fingerprint);
 END;
CREATE TRIGGER IF NOT EXISTS shared_withdrawn AFTER INSERT ON pattern_review WHEN new.state!='active' BEGIN
 UPDATE shared_grant SET revoked=new.at WHERE revoked IS NULL AND review IN
 (SELECT id FROM pattern_review WHERE fingerprint=new.fingerprint);
 END;";

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Rule {
    #[serde(skip)]
    id: i64,
    pub reference: String,
    pub condition: String,
    pub content: String,
}
impl Rule {
    pub fn line(&self) -> String {
        format!(
            "[shared:{}] {} — {}\n",
            self.reference, self.condition, self.content
        )
    }
}

// Restrict before matching. No source content, source paths or other projects'
// memory IDs enter the response. Conflicting matches are withheld together.
fn find(
    db: &Connection,
    target: &str,
    channel: Channel,
    task: &str,
    now: i64,
) -> Result<Option<Rule>> {
    // A workbench on another connection can create the grant tables after
    // this service opened. Step a statement to refresh SQLite's schema cache.
    if task.trim().is_empty()
        || !db
            .prepare_cached(
                "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='shared_grant'",
            )?
            .exists([])?
    {
        return Ok(None);
    }
    let mut q = db.prepare_cached("SELECT g.id,g.reference,g.trigger_text,g.summary
        FROM shared_grant g JOIN pattern_review p ON p.id=g.review
        WHERE g.target=?1 AND g.channel=?2 AND g.revoked IS NULL AND p.state='active'
        AND p.id=(SELECT max(id) FROM pattern_review WHERE fingerprint=p.fingerprint)
        AND (g.member IS NULL OR g.member=(SELECT revision FROM pattern_member
          WHERE fingerprint=p.fingerprint AND project=g.target ORDER BY revision DESC LIMIT 1))
        AND (SELECT count(*) FROM shared_support s WHERE s.grant_id=g.id)>=2
        AND NOT EXISTS(SELECT 1 FROM shared_support s WHERE s.grant_id=g.id AND NOT EXISTS(
            SELECT 1 FROM supported_memory_v2 m JOIN memory_source_ref ref ON ref.memory_id=m.id
            JOIN source_record r ON r.occurrence=ref.occurrence AND r.document_id=ref.document_id
            JOIN source_cursor c ON c.project=r.project AND c.agent=r.agent AND c.path=r.path
            JOIN workspace w ON w.path=r.project
            LEFT JOIN session_catalog sc ON sc.agent=r.agent AND sc.path=r.path AND sc.cwd=r.project
            LEFT JOIN memory raw ON raw.id=r.document_id
            WHERE s.session=CASE WHEN r.agent='opencode' THEN substr(r.position,1,instr(r.position,':')-1)
                  WHEN r.agent='cursor' THEN r.path ELSE sc.native_id END
            AND (raw.state IS NULL OR raw.state IN ('pending','active'))
            AND (raw.valid_until IS NULL OR raw.valid_until>?3)
            AND m.id=s.memory_id AND m.project=r.project AND ref.occurrence=s.occurrence
            AND r.live AND r.role='user' AND m.state='active' AND m.valid_from=s.approved AND m.valid_from<=?3 AND m.sources>0
            AND NOT m.missing_support AND (m.valid_until IS NULL OR m.valid_until>?3)))")?;
    let mut rows = q.query(params![target, channel.name(), now])?;
    let task = task.to_lowercase();
    let mut hit = None;
    while let Some(row) = rows.next()? {
        let condition: String = row.get(2)?;
        let term = condition.to_lowercase();
        if !task.match_indices(&term).any(|(start, _)| {
            let boundary = |c: char| c.is_ascii_alphanumeric();
            !term.is_ascii()
                || (!task[..start].ends_with(boundary)
                    && !task[start + term.len()..].starts_with(boundary))
        }) {
            continue;
        }
        let mut pinned = db.prepare_cached(
            "SELECT r.project,s.repository FROM shared_support s
             JOIN source_record r ON r.occurrence=s.occurrence WHERE s.grant_id=?",
        )?;
        let mut roots = pinned.query([row.get::<_, i64>(0)?])?;
        let mut valid = true;
        while let Some(source) = roots.next()? {
            let dir = std::path::PathBuf::from(source.get::<_, String>(0)?);
            if !dir.is_dir()
                || !dir.canonicalize().is_ok_and(|path| path == dir)
                || memora_memory::source::catalog::repository(&dir)
                    != std::path::Path::new(&source.get::<_, String>(1)?)
            {
                valid = false;
                break;
            }
        }
        if !valid {
            continue;
        }
        if hit.is_some() {
            return Ok(None);
        }
        hit = Some(Rule {
            id: row.get(0)?,
            reference: row.get(1)?,
            condition,
            content: row.get(3)?,
        });
    }
    Ok(hit)
}

impl MemoraService {
    pub(crate) fn shared_candidate(&self, channel: Channel, task: &str, now: i64) -> Option<Rule> {
        find(self.connection(), self.project(), channel, task, now)
            .ok()
            .flatten()
    }

    // Re-check under the same write lock as the receipt. A stale decision or
    // busy database simply leaves the local response intact.
    pub(crate) fn confirm_shared(
        &self,
        rule: &Rule,
        channel: Channel,
        surface: &str,
        task: &str,
        now: i64,
    ) -> bool {
        let attempt = || -> Result<bool> {
            let tx = rusqlite::Transaction::new_unchecked(
                self.connection(),
                rusqlite::TransactionBehavior::Immediate,
            )?;
            // The database may have been busy until after a support expired.
            let now = now.max(memora_storage::unix_now());
            if find(&tx, self.project(), channel, task, now)?.as_ref() != Some(rule) {
                return Ok(false);
            }
            tx.execute(
                "INSERT INTO shared_receipt VALUES(?,?,?)",
                params![rule.id, now, surface],
            )?;
            tx.commit()?;
            Ok(true)
        };
        attempt().unwrap_or(false)
    }

    pub fn recall_for(
        &self,
        request: &memora_context::ContextRequest,
        channel: Channel,
        now: i64,
    ) -> Result<Value> {
        let mut context = self.context(request, now)?;
        let mut reference = None;
        if context.selected.is_empty()
            && context.over_budget.is_empty()
            && context.withheld.is_empty()
            && request.limit != Some(0)
            && let Some(rule) = self.shared_candidate(channel, &request.task, now)
            && context.bytes + rule.line().len() <= request.budget
            && self.confirm_shared(&rule, channel, "memory.recall", &request.task, now)
        {
            context.text.push_str(&rule.line());
            context.bytes = context.text.len();
            reference = Some(rule.reference);
        }
        let mut result = json!(context);
        if let Some(reference) = reference {
            result["shared_context"] = json!([reference]);
        }
        Ok(result)
    }
}

#[cfg(all(test, feature = "workbench"))]
mod tests;
