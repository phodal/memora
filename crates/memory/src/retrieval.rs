//! Lexical matches plus local model vocabulary, filtered before ranking.
use crate::{
    Memory,
    domain::query,
    passage,
    store::{READ, memory},
};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Default, Clone)]
pub struct MemoryRecallRequest {
    pub task: String,
    /// Exact relative paths and identifiers. Never opened or mixed into lexical terms.
    pub files: Vec<String>,
    pub symbols: Vec<String>,
    pub budget: usize,
    pub limit: Option<usize>,
}
impl MemoryRecallRequest {
    // The ranker should see the same hints that nominated a candidate.
    // Use the same sensitivity check on the full query before any inference.
    #[cfg(feature = "local-model")]
    pub fn model_query(&self) -> String {
        let mut task = self.task.clone();
        for hint in self.files.iter().chain(&self.symbols) {
            task.push(' ');
            task.push_str(hint);
        }
        task
    }
    pub fn new(task: impl Into<String>, budget: usize) -> Self {
        Self {
            task: task.into(),
            budget,
            ..Default::default()
        }
    }
}

pub const RERANK_POOL: usize = 16;
pub fn terms(s: &str) -> BTreeSet<String> {
    terms_from_chars(s.chars().take(4096))
}

/// Tokenize an already bounded input. Memory retrieval keeps its original
/// prefix limit while graph sections use the index's file size bound.
pub fn terms_from_chars(chars: impl Iterator<Item = char>) -> BTreeSet<String> {
    let mut words = BTreeSet::new();
    let mut latin = String::new();
    let mut prev = None;
    for c in chars.chain([' ']) {
        let han = ('\u{3400}'..='\u{9fff}').contains(&c);
        if !han && c.is_alphanumeric() {
            latin.push(c.to_ascii_lowercase())
        } else if !latin.is_empty() {
            if latin.len() > 1
                && !matches!(
                    latin.as_str(),
                    "and"
                        | "the"
                        | "for"
                        | "what"
                        | "how"
                        | "our"
                        | "with"
                        | "are"
                        | "can"
                        | "does"
                        | "is"
                        | "of"
                        | "to"
                        | "in"
                        | "on"
                        | "we"
                        | "do"
                )
            {
                words.insert(std::mem::take(&mut latin));
            }
            latin.clear()
        }
        if han && let Some(p) = prev {
            let word = format!("{p}{c}");
            if !matches!(
                word.as_str(),
                "什么"
                    | "如何"
                    | "应该"
                    | "我们"
                    | "哪些"
                    | "项目"
                    | "需要"
                    | "必须"
                    | "怎么"
                    | "可以"
                    | "是否"
            ) {
                words.insert(word);
            }
        }
        prev = han.then_some(c);
    }
    words
}

pub const MIN_SIMILARITY: f32 = 0.44;
// Cross-language queries often have no literal overlap with the right summary.
// Protect both semantic routes before the bounded cross-encoder pass.
const SUMMARY_FLOOR: f32 = 0.40;
const PER_ROUTE: usize = 4;
// Preserve the established leading order before promoting protected semantic candidates.
// This is a first-stage ordering boundary, independent of the returned memory count.
#[cfg(feature = "local-model")]
const PRESERVED_LEADERS: usize = 3;
pub struct Neighbors {
    pub ids: Vec<i64>,
    protected: BTreeSet<i64>,
}
impl Neighbors {
    pub fn load(db: &Connection, project: &str, scores: &HashMap<i64, f32>) -> Result<Self> {
        let mut summaries = BTreeSet::new();
        if !scores.is_empty() {
            let mut stmt = db.prepare(
                "SELECT b.id FROM brief_item b JOIN memory m USING(id)
                 WHERE m.project=? AND (b.rank IS NOT NULL OR m.state='active')",
            )?;
            for id in stmt.query_map([project], |row| row.get::<_, i64>(0))? {
                let id = id?;
                if scores.contains_key(&id) {
                    summaries.insert(id);
                }
            }
        }
        Ok(Self::select(scores, &summaries))
    }
    fn select(scores: &HashMap<i64, f32>, summaries: &BTreeSet<i64>) -> Self {
        let mut sorted = scores
            .iter()
            .filter(|(_, s)| **s >= SUMMARY_FLOOR)
            .map(|(&id, &s)| (id, s))
            .collect::<Vec<_>>();
        sorted.sort_by(|(a, x), (b, y)| y.total_cmp(x).then_with(|| b.cmp(a)));
        let dense = sorted
            .iter()
            .filter(|(_, s)| *s >= MIN_SIMILARITY)
            .map(|(id, _)| *id);
        let brief = sorted
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| summaries.contains(id));
        let protected = dense
            .clone()
            .take(PER_ROUTE)
            .chain(brief.take(PER_ROUTE))
            .collect::<BTreeSet<_>>();
        let mut ids = sorted
            .iter()
            .map(|(id, _)| *id)
            .filter(|id| protected.contains(id))
            .collect::<Vec<_>>();
        ids.extend(dense.filter(|id| !protected.contains(id)));
        ids.truncate(64);
        Self { ids, protected }
    }
}

#[derive(Default, Clone, serde::Serialize)]
pub struct Signals {
    pub strength: crate::Strength,
    pub lexical_rank: Option<usize>,
    pub overlap: usize,
    pub file: bool,
    pub symbol: bool,
    pub locus: bool,
    pub similarity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifecycle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vitality: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drift: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applicability: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub demotion: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

fn is_zero(value: &i32) -> bool {
    *value == 0
}

pub fn anchors(text: &str, request: &crate::MemoryRecallRequest) -> (bool, bool) {
    let mut file = false;
    let mut symbol = false;
    if !request.files.is_empty() {
        for term in text.split(|c: char| !(c.is_alphanumeric() || "_-./\\@".contains(c))) {
            let path = term.trim_end_matches('.').trim_start_matches("./");
            file |= request
                .files
                .iter()
                .any(|f| !path.is_empty() && path == f.trim_start_matches("./"));
            if file {
                break;
            }
        }
    }
    if !request.symbols.is_empty() {
        symbol = text
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .any(|word| !word.is_empty() && request.symbols.iter().any(|s| s == word));
    }
    (file, symbol)
}

fn locus_hit(
    db: &Connection,
    memory_id: i64,
    request: &crate::MemoryRecallRequest,
) -> Result<(bool, bool)> {
    if request.files.is_empty() && request.symbols.is_empty() {
        return Ok((false, false));
    }
    let exists: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='memory_locus')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok((false, false));
    }
    let mut stmt = db.prepare(
        "SELECT path, stable_id, symbol_name FROM memory_locus WHERE memory_id=? ORDER BY path",
    )?;
    let rows = stmt.query_map([memory_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut file = false;
    let mut symbol = false;
    for row in rows {
        let (path, stable_id, symbol_name) = row?;
        file |= request
            .files
            .iter()
            .any(|hint| !hint.is_empty() && hint.trim_start_matches("./") == path);
        symbol |= request
            .symbols
            .iter()
            .any(|hint| !hint.is_empty() && (hint == &symbol_name || hint == &stable_id));
    }
    Ok((file, symbol))
}

pub struct Ranked {
    pub memory: Memory,
    pub signals: Signals,
}

pub fn blend(
    db: &Connection,
    project: &str,
    request: &crate::MemoryRecallRequest,
    now: i64,
    mixed: bool,
    scores: &HashMap<i64, f32>,
) -> Result<Vec<Ranked>> {
    let scope = crate::repository::recall_scope(db, project)?;
    let task = request.task.as_str();
    let q = query(task)?;
    let top = Neighbors::load(db, project, scores)?;
    // A path in a natural-language task is already an FTS phrase. Do not
    // let common directories or extensions like "src" and "rs" vote separately.
    let keys = terms(
        &task
            .split_whitespace()
            .filter(|word| !(word.contains(['/', '\\']) && word.contains('.')))
            .collect::<Vec<_>>()
            .join(" "),
    );
    // Check the stored state before computing support for a large history.
    let sql = format!(
        "{scope}{READ}
        WHERE (?3 OR state='active') AND (status='active' OR (?3 AND status='pending'))
        AND (?6 OR id IN (SELECT rowid FROM terms WHERE terms MATCH ?4) OR status='active'
            OR id IN (SELECT id FROM brief_item) OR id IN (SELECT value FROM json_each(?5)))"
    );
    let mut exact =
        db.prepare(&format!("{scope} SELECT terms.rowid FROM terms JOIN scoped m ON m.id=terms.rowid WHERE terms MATCH ?3 AND (m.status='active' OR (?4 AND m.status='pending')) ORDER BY bm25(terms),terms.rowid DESC"))?;
    let order = exact
        .query_map(params![project, now, q, mixed], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .enumerate()
        .map(|(n, id)| (id, n))
        .collect::<HashMap<_, _>>();
    let mut hints=db.prepare("SELECT coalesce(title,''),coalesce(aliases,''),coalesce(feedback,0) FROM (SELECT ? AS id) x LEFT JOIN brief_item b USING(id) LEFT JOIN recall_hint h ON h.memory_id=x.id")?;
    let mut rows = db.prepare(&sql)?;
    let mut hits = Vec::new();
    for r in rows.query_map(
        params![
            project,
            now,
            mixed,
            q,
            serde_json::to_string(&top.ids)?,
            !request.files.is_empty() || !request.symbols.is_empty()
        ],
        memory,
    )? {
        let m = r?;
        let (title, aliases, feedback): (String, String, i32) =
            hints.query_row([m.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let lexical = order.get(&m.id);
        let overlap = passage::split(&m.content)
            .iter()
            .filter_map(|span| span.text(&m.content))
            .map(|text| {
                let words = terms(&format!("{title} {aliases} {text}"));
                keys.intersection(&words).count()
            })
            .max()
            .unwrap_or_default();
        let cosine = scores.get(&m.id).copied().unwrap_or_default();
        let (file, symbol) = anchors(&m.content, request);
        let (locus_file, locus_symbol) = locus_hit(db, m.id, request)?;
        let locus = locus_file || locus_symbol;
        if !file
            && !symbol
            && !locus
            && !top.protected.contains(&m.id)
            && cosine < MIN_SIMILARITY
            && lexical.is_none()
            && (overlap == 0
                || (overlap == 1 && keys.len() > 3 && terms(&aliases).is_disjoint(&keys)))
        {
            continue;
        }
        let dense = if cosine >= MIN_SIMILARITY {
            600 + ((cosine - MIN_SIMILARITY) * 4500.) as i32
        } else {
            0
        };
        let confirmed_at = m.valid_from.unwrap_or(m.observed_at);
        let (demotion, lifecycle, vitality, drift, reasons) =
            crate::lifecycle::ranking_signals(db, m.id, confirmed_at, now)?;
        let strength = crate::Strength::load(db, project, m.id)?;
        let score = dense
            + strength.bonus()
            + i32::from(file) * 2200
            + i32::from(symbol) * 1500
            + i32::from(locus_file) * 2400
            + i32::from(locus_symbol) * 1800
            + lexical.map_or(0, |i| 1000 + 500 / (1 + *i as i32))
            + 250 * overlap.min(6) as i32
            + feedback * 300
            - demotion;
        hits.push((
            score,
            Ranked {
                signals: Signals {
                    strength,
                    lexical_rank: lexical.map(|n| n + 1),
                    overlap,
                    file: file || locus_file,
                    symbol: symbol || locus_symbol,
                    locus,
                    similarity: scores.get(&m.id).copied(),
                    lifecycle: (lifecycle != "fresh").then_some(lifecycle),
                    vitality: (vitality != "fresh").then_some(vitality),
                    applicability: Some(if drift == "unchecked" {
                        "unchecked".into()
                    } else if drift == "current" {
                        "current".into()
                    } else if drift == "unverifiable" {
                        "uncertain".into()
                    } else {
                        "stale".into()
                    }),
                    drift: (drift != "current").then_some(drift),
                    demotion,
                    reasons,
                },
                memory: m,
            },
        ))
    }
    hits.sort_by_key(|(score, m)| std::cmp::Reverse((*score, m.memory.id)));
    // Preserve offline fallback order. Promote each semantic hit only once.
    #[cfg(feature = "local-model")]
    if let Some(tail) = hits.get_mut(PRESERVED_LEADERS..)
        && !top.protected.is_empty()
    {
        tail.sort_by_key(|(_, m)| !top.protected.contains(&m.memory.id));
    }
    Ok(hits.into_iter().take(100).map(|(_, m)| m).collect())
}

#[cfg(test)]
mod ranking_tests {
    use super::*;
    use crate::lifecycle::STALE_AFTER;
    use crate::{Kind, MemoryStore, Proposal, Review};

    #[test]
    fn stale_vitality_demotes_confirmed_recall() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = MemoryStore::open(":memory:", dir.path())?;
        let mut ids = Vec::new();
        for content in [
            "Keep retry bounded during ranking",
            "Keep retry bounded during ranking as well",
        ] {
            let id = db.propose(
                "local",
                Proposal {
                    kind: Kind::Decision,
                    content: content.into(),
                    topic: None,
                    valid_until: None,
                    replaces: None,
                },
                10,
            )?;
            db.review(id, Review::Approve, "local", 11)?;
            ids.push(id);
        }
        let later = 12 + STALE_AFTER;
        db.record_vitality(ids[0], "memory.recall", None, "retry bounded", later - 10)?;
        let ranked = blend(
            db.connection(),
            db.project(),
            &crate::MemoryRecallRequest::new("retry bounded", 4096),
            later,
            false,
            &HashMap::new(),
        )?;
        assert_eq!(ranked[0].memory.id, ids[0]);
        assert!(ranked[1].signals.demotion > ranked[0].signals.demotion);
        Ok(())
    }
}

#[cfg(all(test, feature = "local-model"))]
mod tests {
    use super::*;
    use crate::{Kind, MemoryStore, Proposal};

    #[test]
    fn dense_scores_cannot_override_review() -> Result<()> {
        use crate::Review;
        let dir = tempfile::tempdir()?;
        std::fs::write(
            dir.path().join("AGENTS.md"),
            "approved\ncandidate\nrefused\n",
        )?;
        let mut db = MemoryStore::open(":memory:", dir.path())?;
        db.scan(dir.path(), false, 1)?;
        let id = |q| db.search(Some(q), None, 1, 1).map(|hits| hits[0].id);
        let (approved, pending, rejected) = (id("approved")?, id("candidate")?, id("refused")?);
        db.propose_source(pending, "owner", 1)?;
        db.review(approved, Review::Approve, "owner", 2)?;
        db.review(rejected, Review::Reject, "owner", 2)?;
        let scores = HashMap::from([(approved, 0.61), (pending, 0.85), (rejected, 0.98)]);
        let task = crate::MemoryRecallRequest::new("unrelated", 4096);
        let ids = |mixed| -> Result<Vec<_>> {
            Ok(
                blend(db.connection(), db.project(), &task, 3, mixed, &scores)?
                    .into_iter()
                    .map(|hit| hit.memory.id)
                    .collect(),
            )
        };
        assert_eq!(ids(false)?, [approved]);
        assert_eq!(ids(true)?, [pending, approved]);
        Ok(())
    }

    #[test]
    fn cross_language_candidates_survive_literal_matches() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut db = MemoryStore::open(":memory:", dir.path())?;
        let mut add = |content: String| {
            db.propose(
                "demo",
                Proposal {
                    kind: Kind::Decision,
                    content,
                    topic: None,
                    replaces: None,
                    valid_until: None,
                },
                1,
            )
        };
        let brief = add("数据库改动需要回退脚本".into())?;
        let dense = add("发布时保留回滚预案".into())?;
        let weak = add("已完成的其他事项".into())?;
        let mut scores = HashMap::from([(brief, 0.42), (dense, 0.73), (weak, 0.39)]);
        for i in 0..110 {
            scores.insert(add(format!("migration rollback unrelated log {i}"))?, 0.48);
        }
        db.connection().execute(
            "INSERT INTO brief_item(id,title,rank) VALUES(?1,'决策',1),(?2,'清单',2)",
            params![brief, weak],
        )?;
        let run = |scores| -> Result<Vec<Memory>> {
            Ok(blend(
                db.connection(),
                db.project(),
                &crate::MemoryRecallRequest::new("migration rollback", 4096),
                2,
                true,
                scores,
            )?
            .into_iter()
            .map(|r| r.memory)
            .collect())
        };
        let empty = Default::default();
        let plain = run(&empty)?;
        let results = run(&scores)?;
        let ids = results
            .iter()
            .take(RERANK_POOL)
            .map(|m| m.id)
            .collect::<Vec<_>>();
        assert!(ids.contains(&brief) && ids.contains(&dense));
        assert!(!results.iter().any(|m| m.id == weak));
        assert_eq!(ids.iter().collect::<BTreeSet<_>>().len(), ids.len());
        assert_eq!(
            &ids[..3],
            plain.iter().take(3).map(|m| m.id).collect::<Vec<_>>()
        );
        Ok(())
    }
}
