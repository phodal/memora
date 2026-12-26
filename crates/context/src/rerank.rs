//! BGE cross-encoder logits from the offline llama.cpp server.
use crate::passages::Selections;
use anyhow::Result;
use memora_memory::{Memory, domain::sensitive, passage};
use memora_model::{LlamaRerank, Rerank as ModelRerank};
use std::collections::HashMap;

/// Bound the number of documents sent to the cross-encoder, independently of the output budget.
pub use memora_memory::retrieval::RERANK_POOL as POOL;
pub use memora_model::RERANK_MODEL as MODEL;
const RRF_K: f32 = 60.;

fn infer(
    db: &rusqlite::Connection,
    task: &str,
    hits: &[Memory],
    passages: &Selections,
) -> Result<Vec<f32>> {
    // Rank the best source passage instead of an arbitrary prefix. Aliases are
    // part of the scoring copy only, never part of the returned evidence.
    let mut documents = hits
        .iter()
        .map(|m| {
            passages
                .get(&m.id)
                .and_then(|spans| spans.first())
                .map_or_else(
                    || m.content.clone(),
                    |span| passage::scoring_text(&m.content, *span),
                )
        })
        .collect::<Vec<_>>();
    if task.is_ascii()
        && task.bytes().any(|b| b.is_ascii_alphabetic())
        && task.split_whitespace().count() <= 8
    {
        use rusqlite::OptionalExtension;
        let mut hint =
            db.prepare("SELECT aliases FROM recall_hint WHERE memory_id=? AND aliases!=''")?;
        for (m, document) in hits.iter().zip(&mut documents) {
            if let Some(aliases) = hint
                .query_row([m.id], |r| r.get::<_, String>(0))
                .optional()?
                && !sensitive(&aliases)
            {
                document.push('\n');
                document.extend(aliases.chars().take(320));
            }
        }
    }
    let port = memora_memory::models::Settings::read(db)
        .map(|settings| settings.rerank)
        .unwrap_or(memora_model::DEFAULT_RERANK_PORT);
    let ranker = LlamaRerank::new(memora_memory::embedding::client(3), port);
    let query = task.chars().take(256).collect::<String>();
    let mut scores = ranker.rerank(&query, &documents)?;
    if task
        .split_whitespace()
        .filter(|word| word.bytes().any(|b| b.is_ascii_alphabetic()))
        .count()
        > 8
    {
        let (indices, translated) = english_documents(db, hits)?;
        if !translated.is_empty()
            && let Ok(extra) = ranker.rerank(&query, &translated)
        {
            for (i, english) in indices.into_iter().zip(extra) {
                scores[i] = scores[i].max(english);
            }
        }
    }
    Ok(scores)
}

fn english_documents(
    db: &rusqlite::Connection,
    hits: &[Memory],
) -> Result<(Vec<usize>, Vec<String>)> {
    let mut stmt =
        db.prepare("SELECT digest,translation FROM english_summary WHERE memory_id=?")?;
    let mut indices = Vec::new();
    let mut translated = Vec::new();
    for (i, m) in hits.iter().enumerate() {
        let mut rows = stmt.query([m.id])?;
        if let Some(row) = rows.next()?
            && row.get::<_, String>(0)? == blake3::hash(m.content.as_bytes()).to_hex().as_str()
        {
            indices.push(i);
            translated.push(row.get::<_, String>(1)?.chars().take(480).collect());
        }
    }
    Ok((indices, translated))
}

// Cross-encoder logits are not calibrated probabilities. Fuse the two rank
// orders, retaining eligible first-stage evidence for the context budget.
fn fused_order(scores: &[f32]) -> Vec<usize> {
    let mut rank = (0..scores.len()).collect::<Vec<_>>();
    rank.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
    let mut positions = vec![0; scores.len()];
    for (i, &index) in rank.iter().enumerate() {
        positions[index] = i;
    }
    let rrf = |index: usize| 1. / (RRF_K + index as f32) + 1. / (RRF_K + positions[index] as f32);
    rank.sort_by(|&a, &b| {
        rrf(b)
            .total_cmp(&rrf(a))
            .then(positions[a].cmp(&positions[b]))
    });
    rank
}

#[derive(Default)]
pub struct Rerank {
    pub relevance: HashMap<i64, f32>,
    offline: bool,
}
impl Rerank {
    pub fn offline(&self) -> bool {
        self.offline
    }

    pub fn select(
        &mut self,
        db: &rusqlite::Connection,
        task: &str,
        hits: Vec<Memory>,
    ) -> Vec<Memory> {
        let request = crate::ContextRequest::new(task, 0);
        let passages = hits
            .iter()
            .map(|m| (m.id, crate::passages::rank(m, &request, &[])))
            .collect();
        self.rank(db, task, hits, &passages)
    }

    pub(crate) fn rank(
        &mut self,
        db: &rusqlite::Connection,
        task: &str,
        mut hits: Vec<Memory>,
        passages: &Selections,
    ) -> Vec<Memory> {
        hits.retain(|m| !sensitive(&m.content));
        hits.truncate(POOL);
        let unseen = hits
            .iter()
            .filter(|m| !self.relevance.contains_key(&m.id))
            .cloned()
            .collect::<Vec<_>>();
        if !self.offline && !unseen.is_empty() {
            match infer(db, task, &unseen, passages) {
                Ok(scores) => self
                    .relevance
                    .extend(unseen.iter().map(|m| m.id).zip(scores)),
                Err(_) => self.offline = true,
            }
        }
        if self.offline {
            return hits;
        }
        let scores = hits
            .iter()
            .map(|m| self.relevance[&m.id])
            .collect::<Vec<_>>();
        fused_order(&scores)
            .into_iter()
            .map(|i| hits[i].clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn translations_follow_source_content_and_candidate_position() -> Result<()> {
        use memora_memory::{Kind, MemoryStore, Proposal};
        let dir = tempfile::tempdir()?;
        let mut center = MemoryStore::open(":memory:", dir.path())?;
        let mut hits = Vec::new();
        for text in ["缺少索引", "内容已修改", "发布前核对版本"] {
            let id = center.propose(
                "demo",
                Proposal {
                    kind: Kind::Decision,
                    content: text.into(),
                    topic: None,
                    replaces: None,
                    valid_until: None,
                },
                1,
            )?;
            hits.push(center.explain(id, 2)?.memory);
        }
        let digest = blake3::hash(hits[2].content.as_bytes())
            .to_hex()
            .to_string();
        center.connection().execute("INSERT INTO english_summary VALUES (?1,'obsolete','old'),(?2,?3,'verify release version')",rusqlite::params![hits[1].id,hits[2].id,digest])?;
        let (positions, text) = english_documents(center.connection(), &hits)?;
        assert_eq!(positions, [2]);
        assert_eq!(text, ["verify release version"]);
        assert_eq!(hits[2].content, "发布前核对版本");
        Ok(())
    }
    #[test]
    fn fusion_keeps_candidates_even_when_logits_are_negative() {
        let order = fused_order(&[-8., -2.1, -5., -3.]);
        assert_eq!(order.len(), 4);
        assert_eq!(order[0], 1);
        assert_eq!(fused_order(&[0., 0., 0.]), [0, 1, 2]);
        assert!(fused_order(&[]).is_empty());
    }
}
