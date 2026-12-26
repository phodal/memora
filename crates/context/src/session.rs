//! Trusted, local history. An occurrence identifies a live evidence row in this
//! database, not a deduplicated memory. No source file is opened at query time.
use crate::{ContextEngine, RetrievalMode};
use anyhow::{Result, ensure};
use memora_memory::{
    Kind, State, query,
    store::{SCOPED, name},
};
use rusqlite::params;
use serde::Serialize;

pub struct SessionQuery<'a> {
    pub query: &'a str,
    pub agent: Option<&'a str>,
    pub kind: Option<Kind>,
    pub limit: u32,
    pub offset: u32,
}
impl<'a> SessionQuery<'a> {
    pub fn new(query: &'a str) -> Self {
        Self {
            query,
            agent: None,
            kind: None,
            limit: 20,
            offset: 0,
        }
    }
}
#[derive(Serialize, Debug)]
pub struct SessionPage {
    pub items: Vec<SessionHit>,
    pub total: usize,
    pub mode: RetrievalMode,
}
#[derive(Serialize, Debug)]
pub struct SessionHit {
    pub occurrence: i64,
    pub id: i64,
    pub agent: String,
    pub session: String,
    pub role: String,
    pub event_time: Option<String>,
    pub content: String,
    pub state: State,
    pub kind: Kind,
    pub similarity: Option<f32>,
}
use memora_memory::source::session::session_name;
pub use memora_memory::source::session::{SessionMessage, SessionWindow};
pub(crate) fn excerpt(content: &str, q: &str) -> String {
    let lower = content.to_ascii_lowercase();
    let pos = q
        .split_whitespace()
        .filter_map(|word| lower.find(&word.to_ascii_lowercase()))
        .min()
        .unwrap_or(0);
    let start = content[..pos]
        .char_indices()
        .rev()
        .nth(64)
        .map_or(0, |(i, _)| i);
    let mut s: String = content[start..].chars().take(240).collect();
    if start + s.len() < content.len() {
        s.push('…');
    }
    if start > 0 {
        s.insert(0, '…');
    }
    s
}

impl ContextEngine<'_> {
    /// Search conversations only. Keep every occurrence, including repeated text
    /// across sessions. A missing model never drops exact keyword matches.
    pub fn search_sessions(&self, request: &SessionQuery<'_>, now: i64) -> Result<SessionPage> {
        let mut page = self.session_candidates(request, now, request.query.trim(), true)?;
        for hit in &mut page.items {
            hit.content = excerpt(&hit.content, request.query.trim());
        }
        Ok(page)
    }

    pub(crate) fn session_candidates(
        &self,
        request: &SessionQuery<'_>,
        now: i64,
        keywords: &str,
        semantic: bool,
    ) -> Result<SessionPage> {
        ensure!((1..=100).contains(&request.limit), "limit must be 1..100");
        let q = request.query.trim();
        let terms = (!keywords.is_empty())
            .then(|| query(keywords))
            .transpose()?;
        let (mode, dense) = if semantic {
            self.history_neighbors(q, now)
        } else {
            (RetrievalMode::Lexical, Default::default())
        };
        let encoded = serde_json::to_string(&dense)?;
        // Page over evidence IDs, not message bodies. Fetch visibility and content
        // only for that page. The count survives an offset past the last match.
        // Let FTS drive the join for selective queries. A browse request has
        // no FTS expression and only walks memories in this project.
        let candidates = if terms.is_none() {
            "SELECT id,NULL AS score,NULL AS similarity FROM library_memory WHERE project=?1"
        } else {
            "SELECT id,min(score) AS score,max(similarity) AS similarity FROM (
                SELECT rowid AS id,bm25(terms) AS score,NULL AS similarity FROM terms WHERE terms MATCH ?3
                UNION ALL SELECT rowid,bm25(source_terms),NULL FROM source_terms WHERE source_terms MATCH ?3
                UNION ALL
                SELECT CAST(key AS INTEGER),NULL,value FROM json_each(?4)
            ) GROUP BY id"
        };
        let sql = format!("{SCOPED},
        candidates AS MATERIALIZED ({candidates}),
        hits AS MATERIALIZED (
          SELECT e.occurrence,c.score,c.similarity,e.observed_at
          FROM source_messages e JOIN candidates c ON e.id=c.id
          WHERE e.project=?1 AND (?5 IS NULL OR e.agent=?5) AND (?6 IS NULL OR e.kind=?6)
        ), page AS (
          SELECT * FROM hits ORDER BY (score IS NOT NULL) DESC,score,similarity DESC,observed_at DESC,occurrence DESC
          LIMIT ?7 OFFSET ?8
        ), details AS MATERIALIZED (
          SELECT p.*,e.id,e.agent,e.path,e.position,e.role,e.event_time,e.content,
                 coalesce((SELECT status FROM scoped WHERE id=e.id),'source') AS status,e.kind
          FROM page p JOIN source_messages e ON e.occurrence=p.occurrence
          WHERE e.occurrence IN (SELECT occurrence FROM page) AND e.project=?1
        )
        SELECT d.occurrence,d.id,d.agent,d.path,d.position,d.role,d.event_time,d.content,d.status,d.kind,
               d.similarity,t.n
        FROM (SELECT count(*) AS n FROM hits) t LEFT JOIN details d ON 1
        ORDER BY (d.score IS NOT NULL) DESC,d.score,d.similarity DESC,d.observed_at DESC,d.occurrence DESC");
        let mut stmt = self.db.prepare(&sql)?;
        let mut rows = stmt.query(params![
            self.project,
            now,
            terms,
            encoded,
            request.agent,
            request.kind.map(name),
            request.limit,
            request.offset
        ])?;
        let mut items = Vec::new();
        let mut total = 0;
        while let Some(r) = rows.next()? {
            total = r.get::<_, i64>(11)? as usize;
            let Some(occurrence) = r.get(0)? else { break };
            let agent: String = r.get(2)?;
            let session = session_name(&agent, &r.get::<_, String>(3)?, &r.get::<_, String>(4)?);
            items.push(SessionHit {
                occurrence,
                id: r.get(1)?,
                agent,
                session,
                role: r.get(5)?,
                event_time: r.get(6)?,
                content: r.get(7)?,
                state: serde_json::from_value(r.get::<_, String>(8)?.into())?,
                kind: serde_json::from_value(r.get::<_, String>(9)?.into())?,
                similarity: r.get(10)?,
            });
        }
        Ok(SessionPage { items, total, mode })
    }

    fn history_neighbors(
        &self,
        _q: &str,
        _now: i64,
    ) -> (RetrievalMode, std::collections::HashMap<i64, f32>) {
        #[cfg(feature = "local-model")]
        if !_q.is_empty() {
            match memora_memory::embedding::scores(self.db, self.project, _q, _now, true) {
                Ok(mut scores) if !scores.is_empty() => {
                    scores.retain(|_, s| *s >= crate::retrieval::MIN_SIMILARITY);
                    return (RetrievalMode::Hybrid, scores);
                }
                Err(_) => return (RetrievalMode::EmbeddingOffline, Default::default()),
                _ => {}
            }
        }
        (RetrievalMode::Lexical, Default::default())
    }

    pub fn session_window(
        &self,
        occurrence: i64,
        before: usize,
        after: usize,
    ) -> Result<SessionWindow> {
        memora_memory::source::session::session_window(
            self.db,
            self.project,
            occurrence,
            before,
            after,
        )
    }
}
