//! Shared delivery is opt-in per approved revision, exact target and host
//! channel. Nothing in the task or MCP arguments selects a wider scope.
use crate::MemoraService;
mod actions;
mod cache;
mod coverage;
mod english;
mod facets;
pub(crate) use cache::ScoreCache;
mod matching;
#[cfg(feature = "workbench")]
mod prewarm;
#[cfg(feature = "workbench")]
pub(crate) use prewarm::Prewarm;
mod queries;
pub(crate) use queries::asks_separately;
mod second;
mod vectors;
use anyhow::Result;
#[cfg(feature = "workbench")]
pub(crate) use matching::Decision;
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};

pub use memora_memory::shared::Channel;

#[cfg(feature = "workbench")]
pub(crate) const SCHEMA:&str="
CREATE TABLE IF NOT EXISTS shared_grant(
 id INTEGER PRIMARY KEY, review INTEGER NOT NULL REFERENCES pattern_review(id),
 target TEXT NOT NULL, channel TEXT NOT NULL, trigger_text TEXT NOT NULL, summary TEXT NOT NULL,
 reference TEXT NOT NULL UNIQUE, member INTEGER, created INTEGER NOT NULL, revoked INTEGER);
CREATE TABLE IF NOT EXISTS shared_facets(
 grant_id INTEGER PRIMARY KEY REFERENCES shared_grant(id) ON DELETE CASCADE,
 identity BLOB NOT NULL, probe BLOB NOT NULL, data BLOB NOT NULL);
CREATE TRIGGER IF NOT EXISTS shared_facets_revoke AFTER UPDATE OF revoked ON shared_grant
 WHEN new.revoked IS NOT NULL BEGIN
 DELETE FROM shared_facets WHERE grant_id=new.id;
 END;
CREATE TABLE IF NOT EXISTS shared_policy(
 grant_id INTEGER PRIMARY KEY REFERENCES shared_grant, semantic INTEGER NOT NULL DEFAULT 0,
 topic TEXT NOT NULL DEFAULT '');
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
    #[serde(skip)]
    topic: String,
    #[serde(skip)]
    group: bool,
    #[serde(skip)]
    semantic: bool,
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
fn eligible(db: &Connection, target: &str, channel: Channel, now: i64) -> Result<Vec<Rule>> {
    // A workbench on another connection can create the grant tables after
    // this service opened. Step a statement to refresh SQLite's schema cache.
    let mut tables =
        db.prepare_cached("SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?")?;
    if !tables.exists(["shared_grant"])? {
        return Ok(vec![]);
    }
    // An older database may be opened by a CLI without starting Workbench.
    let policy = if tables.exists(["shared_policy"])? {
        "shared_policy"
    } else {
        "(SELECT NULL AS grant_id,0 AS semantic,'' AS topic)"
    };
    let mut q=db.prepare_cached(&format!("SELECT g.id,g.reference,g.trigger_text,g.summary,
            g.member IS NOT NULL,coalesce(opt.semantic,0),coalesce(opt.topic,''),
            CASE WHEN instr(p.fingerprint,':')=0 THEN p.id END
        FROM shared_grant g JOIN pattern_review p ON p.id=g.review
        LEFT JOIN {policy} opt ON opt.grant_id=g.id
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
            AND NOT m.missing_support AND (m.valid_until IS NULL OR m.valid_until>?3)))
        ORDER BY g.id"))?;
    let mut rows = q.query(params![target, channel.name(), now])?;
    let mut rules = vec![];
    // Reuse filesystem checks only inside this eligibility pass. Delivery
    // opens a fresh pass even when scores come from the query cache.
    let mut verified = std::collections::HashSet::new();
    while let Some(row) = rows.next()? {
        if let Some(review) = row.get::<_, Option<i64>>(7)? {
            #[cfg(feature = "workbench")]
            if !crate::library::patterns::legacy_available(db, now, review).unwrap_or(false) {
                continue;
            }
            #[cfg(not(feature = "workbench"))]
            {
                // This build cannot reconstruct V1 approval fingerprints.
                let _ = review;
                continue;
            }
        }
        let mut pinned = db.prepare_cached(
            "SELECT r.project,s.repository FROM shared_support s
             JOIN source_record r ON r.occurrence=s.occurrence WHERE s.grant_id=?",
        )?;
        let mut roots = pinned.query([row.get::<_, i64>(0)?])?;
        let mut valid = true;
        while let Some(source) = roots.next()? {
            let dir = std::path::PathBuf::from(source.get::<_, String>(0)?);
            let root = std::path::PathBuf::from(source.get::<_, String>(1)?);
            let binding = (dir, root);
            if verified.contains(&binding) {
                continue;
            }
            let (dir, root) = &binding;
            if !dir.is_dir()
                || !dir.canonicalize().is_ok_and(|path| path == *dir)
                || memora_memory::source::catalog::repository(dir) != *root
            {
                valid = false;
                break;
            }
            verified.insert(binding);
        }
        if !valid {
            continue;
        }
        rules.push(Rule {
            id: row.get(0)?,
            reference: row.get(1)?,
            condition: row.get(2)?,
            content: row.get(3)?,
            group: row.get(4)?,
            semantic: row.get(5)?,
            topic: row.get(6)?,
        });
    }
    Ok(rules)
}

// A short-lived plan belongs to one request. Keep the full eligibility set
// so concurrent grants, revocations and newly introduced conflicts invalidate it.
pub(crate) struct Selection {
    channel: Channel,
    candidates: Vec<Rule>,
    pub chosen: Vec<Rule>,
    checked_pair: bool,
}

impl MemoraService {
    pub(crate) fn shared_selection(
        &self,
        channel: Channel,
        task: &str,
        now: i64,
        semantic: bool,
    ) -> Option<Selection> {
        self.selection_with_status(channel, task, now, semantic).0
    }

    pub(crate) fn selection_with_status(
        &self,
        channel: Channel,
        task: &str,
        now: i64,
        semantic: bool,
    ) -> (Option<Selection>, bool) {
        if task.trim().is_empty() {
            return (None, false);
        }
        let Ok(candidates) = eligible(self.connection(), self.project(), channel, now) else {
            return (None, false);
        };
        let matching::Matches {
            chosen,
            complete,
            checked_pair,
            indexed,
        } = matching::choose(self, channel, &candidates, task, semantic);
        let complete = if matches!(channel, Channel::Hook) && chosen.is_empty() {
            complete && indexed && self.reusable_miss(&candidates, now).unwrap_or(false)
        } else {
            complete
        };
        let plan = (!chosen.is_empty()).then_some(Selection {
            channel,
            candidates,
            checked_pair,
            chosen,
        });
        (plan, complete)
    }

    // A hook miss says nothing about an independent MCP scope. Compare
    // the live policies and derived indexes inside SQLite, without reading
    // MCP-only summaries into the hook or recording a delivery.
    fn reusable_miss(&self, candidates: &[Rule], now: i64) -> Result<bool> {
        if candidates.is_empty() || !candidates.iter().all(|r| r.semantic) {
            return Ok(false);
        }
        let tx = self.connection().unchecked_transaction()?;
        if self.has_other_recall_sources(now)?
            || eligible(&tx, self.project(), Channel::Hook, now)? != candidates
        {
            return Ok(false);
        }
        let identical = tx.query_row(
            "WITH live AS (
                SELECT g.id,g.channel,g.review,g.member,g.trigger_text,g.summary,p.semantic,p.topic,
                       row_number() OVER (PARTITION BY g.channel ORDER BY g.id) AS ordinal
                FROM shared_grant g LEFT JOIN shared_policy p ON p.grant_id=g.id
                WHERE g.target=?1 AND g.revoked IS NULL AND g.channel IN ('hook','mcp')
             )
             SELECT (SELECT count(*) FROM live WHERE channel='hook')=?2
             AND (SELECT count(*) FROM live WHERE channel='mcp')=?2
             AND NOT EXISTS (
                SELECT 1 FROM live m WHERE m.channel='mcp' AND NOT EXISTS(
                   SELECT 1 FROM live h JOIN shared_facets a ON a.grant_id=h.id
                   JOIN shared_facets b ON b.grant_id=m.id
                   WHERE h.channel='hook' AND h.ordinal=m.ordinal AND h.review=m.review AND h.member IS m.member
                     AND h.trigger_text=m.trigger_text AND h.summary=m.summary
                     AND h.semantic=m.semantic AND h.topic=m.topic
                     AND a.identity=b.identity AND a.probe=b.probe AND a.data=b.data
                )
             )",
            params![self.project(), i64::try_from(candidates.len())?],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(identical)
    }

    // No model call under a SQLite transaction. Revalidate the entire set and
    // record only the items which survived the caller's final wire budget.
    pub(crate) fn confirm_shared(
        &self,
        plan: &Selection,
        ids: &[String],
        surface: &str,
        now: i64,
    ) -> bool {
        self.confirm_delivery(plan, ids, surface, now).is_some()
    }

    // None means delivery was cancelled. Some(true) also certifies that
    // a split miss can be reported without suppressing an independent lookup.
    pub(crate) fn confirm_delivery(
        &self,
        plan: &Selection,
        ids: &[String],
        surface: &str,
        now: i64,
    ) -> Option<bool> {
        if ids.is_empty() {
            return None;
        }
        let attempt = || -> Result<Option<bool>> {
            let tx = rusqlite::Transaction::new_unchecked(
                self.connection(),
                rusqlite::TransactionBehavior::Immediate,
            )?;
            let now = now.max(memora_storage::unix_now());
            if eligible(&tx, self.project(), plan.channel, now)? != plan.candidates {
                return Ok(None);
            }
            let mut count = 0;
            for rule in &plan.chosen {
                if ids.contains(&rule.reference) {
                    tx.execute(
                        "INSERT INTO shared_receipt VALUES(?,?,?)",
                        params![rule.id, now, surface],
                    )?;
                    count += 1;
                }
            }
            if count != ids.len() {
                return Ok(None);
            }
            let checked = matches!(plan.channel, Channel::Hook)
                && plan.checked_pair
                && ids.len() == plan.chosen.len()
                && self.can_reuse_split(plan, now).unwrap_or(false);
            tx.commit()?;
            Ok(Some(checked))
        };
        attempt().ok().flatten()
    }

    // This runs in the receipt transaction. Compare policies inside SQLite:
    // no MCP-only text, references or counts are returned to the hook.
    fn can_reuse_split(&self, plan: &Selection, now: i64) -> Result<bool> {
        if self.has_other_recall_sources(now)? {
            return Ok(false);
        }
        const NO_EXTRA_GRANTS: &str = "SELECT (SELECT count(*) FROM shared_grant WHERE target=?1 AND channel='hook' AND revoked IS NULL)=?2
            AND NOT EXISTS (
              SELECT g.review,g.member,g.trigger_text,g.summary,p.semantic,p.topic
                FROM shared_grant g LEFT JOIN shared_policy p ON p.grant_id=g.id
                WHERE g.target=?1 AND g.channel='mcp' AND g.revoked IS NULL
              EXCEPT
              SELECT g.review,g.member,g.trigger_text,g.summary,p.semantic,p.topic
                FROM shared_grant g LEFT JOIN shared_policy p ON p.grant_id=g.id
                WHERE g.target=?1 AND g.channel='hook' AND g.revoked IS NULL)";
        Ok(self.connection().query_row(
            NO_EXTRA_GRANTS,
            params![self.project(), i64::try_from(plan.candidates.len())?],
            |row| row.get(0),
        )?)
    }

    pub fn recall_for(
        &self,
        request: &memora_context::ContextRequest,
        channel: Channel,
        now: i64,
    ) -> Result<Value> {
        self.recall_with_rules(request, channel, false, now)
    }

    /// Explicit standalone rule grants are a fallback after project and workbench rules.
    pub fn recall_with_rules(
        &self,
        request: &memora_context::ContextRequest,
        channel: Channel,
        include_rules: bool,
        now: i64,
    ) -> Result<Value> {
        Ok(self
            .recall_with_status(request, channel, include_rules, now)?
            .0)
    }

    /// The second value indicates a completed miss. Never infer this from
    /// empty output after a timeout, a budget exclusion or a failed receipt.
    pub fn recall_with_status(
        &self,
        request: &memora_context::ContextRequest,
        channel: Channel,
        include_rules: bool,
        now: i64,
    ) -> Result<(Value, bool)> {
        let mut context = self.context(request, now)?;
        let mut confirmed_miss = false;
        let mut ids = vec![];
        if context.selected.is_empty()
            && context.over_budget.is_empty()
            && context.withheld.is_empty()
            && request.limit != Some(0)
        {
            let (plan, complete) = self.selection_with_status(channel, &request.task, now, true);
            confirmed_miss = complete && plan.is_none() && context.conflicts.is_empty();
            if let Some(plan) = plan {
                let mut extra = String::new();
                for rule in &plan.chosen {
                    let line = rule.line();
                    if context.bytes + extra.len() + line.len() <= request.budget {
                        extra.push_str(&line);
                        ids.push(rule.reference.clone());
                        if Some(ids.len()) == request.limit {
                            break;
                        }
                    }
                }
                if self.confirm_shared(&plan, &ids, "memory.recall", now) {
                    context.text.push_str(&extra);
                } else {
                    ids.clear()
                }
            } else if include_rules {
                let (lines, no_matches) = self.store.shared_lines_with_status(
                    request,
                    channel,
                    now,
                    request.budget.saturating_sub(context.bytes),
                    str::len,
                )?;
                confirmed_miss &= no_matches;
                context.text.extend(lines);
            }
            context.bytes = context.text.len();
        }
        let mut result = json!(context);
        if !ids.is_empty() {
            result["shared_context"] = json!(ids)
        }
        Ok((result, confirmed_miss && context.text.is_empty()))
    }
}

#[cfg(all(test, feature = "workbench"))]
mod tests;
