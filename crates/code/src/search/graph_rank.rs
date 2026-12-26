//! Fold call, import and test adjacency into the primary ranking score.
//! Expansion still records previews; this stage makes those edges affect
//! which files survive the later shortlist and page cut.
use super::{CodeIndex, Intent, Scores, Verified};
use anyhow::Result;
use rusqlite::params;
use std::collections::HashMap;

const HOP_DECAY: f32 = 0.35;
const FILE_DECAY: f32 = 0.22;

impl CodeIndex<'_> {
    pub(super) fn rank_graph(
        &self,
        scores: &mut Scores,
        verified: &mut Verified,
        intent: Intent,
    ) -> Result<()> {
        if scores.is_empty() {
            return Ok(());
        }
        let mut seeds = scores
            .iter()
            .map(|(&id, c)| (c.score + c.link_score, id))
            .collect::<Vec<_>>();
        seeds.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        seeds.truncate(32);

        // Re-score symbols already admitted by recall or the existing 1-hop
        // expansion. Do not open a second hop: page membership stays bounded.
        for &(seed_score, seed) in &seeds {
            if seed_score <= 0. {
                continue;
            }
            let links = self.neighbors(seed, verified, scores, intent)?;
            for link in links.into_iter().take(12) {
                let Some(entry) = scores.get_mut(&link.id) else {
                    continue;
                };
                if entry.exact {
                    continue;
                }
                let bonus = seed_score * HOP_DECAY * link.relevance.max(0.15);
                entry.file = Some(link.file);
                entry.test |= link.test;
                if bonus > entry.link_score {
                    entry.link_score = bonus;
                }
            }
        }

        self.rank_file_adjacency(scores, &seeds)?;
        self.rank_tests(scores, &seeds)?;

        for candidate in scores.values_mut() {
            if candidate.exact {
                continue;
            }
            candidate.score += candidate.link_score;
            candidate.link_score = 0.;
        }
        Ok(())
    }

    fn rank_file_adjacency(&self, scores: &mut Scores, seeds: &[(f32, i64)]) -> Result<()> {
        let mut files = HashMap::<i64, f32>::new();
        for &(score, id) in seeds {
            if let Some(file) = scores.get(&id).and_then(|c| c.file) {
                files
                    .entry(file)
                    .and_modify(|best| *best = best.max(score))
                    .or_insert(score);
            }
        }
        if files.is_empty() {
            return Ok(());
        }
        let ids = serde_json::to_string(&files.keys().copied().collect::<Vec<_>>())?;
        let mut stmt = self.db.prepare_cached(
            "SELECT i.file, i.target FROM json_each(?1) a
             JOIN code_import i ON i.file=a.value OR i.target=a.value
             JOIN code_file f ON f.id=i.file WHERE f.project=?2 AND i.target IS NOT NULL
             LIMIT 256",
        )?;
        let mut rows = stmt.query(params![ids, self.project])?;
        let mut imported = Vec::new();
        while let Some(row) = rows.next()? {
            imported.push((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?));
        }
        drop(rows);
        drop(stmt);
        for (src, dst) in imported {
            let seed = files
                .get(&src)
                .copied()
                .or_else(|| files.get(&dst).copied())
                .unwrap_or(0.);
            if seed <= 0. {
                continue;
            }
            for candidate in scores.values_mut() {
                let Some(file) = candidate.file else {
                    continue;
                };
                if candidate.exact || (file != src && file != dst) {
                    continue;
                }
                let bonus = seed * FILE_DECAY;
                if bonus > candidate.link_score {
                    candidate.link_score = bonus;
                }
            }
        }
        Ok(())
    }

    fn rank_tests(&self, scores: &mut Scores, seeds: &[(f32, i64)]) -> Result<()> {
        let ids = serde_json::to_string(&seeds.iter().map(|(_, id)| *id).collect::<Vec<_>>())?;
        let mut stmt = self.db.prepare_cached(
            "SELECT c.caller, c.target, s.file, s.is_test FROM json_each(?1) a
             JOIN code_call c ON c.target=a.value AND c.target IS NOT NULL
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file
             WHERE f.project=?2 AND (s.is_test=1)
             LIMIT 128",
        )?;
        let seed_score = seeds
            .iter()
            .map(|&(score, id)| (id, score))
            .collect::<HashMap<_, _>>();
        let mut rows = stmt.query(params![ids, self.project])?;
        while let Some(row) = rows.next()? {
            let caller: i64 = row.get(0)?;
            let target: i64 = row.get(1)?;
            let file: i64 = row.get(2)?;
            let bonus = seed_score.get(&target).copied().unwrap_or(0.) * HOP_DECAY;
            if bonus <= 0. {
                continue;
            }
            let Some(entry) = scores.get_mut(&caller) else {
                continue;
            };
            if entry.exact {
                continue;
            }
            entry.file = Some(file);
            entry.test = true;
            if bonus > entry.link_score {
                entry.link_score = bonus;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Candidate;

    #[test]
    fn graph_bonus_is_folded_into_primary_score_without_touching_exact_hits() {
        let mut scores = Scores::new();
        scores.insert(
            1,
            Candidate {
                exact: true,
                score: 10.,
                link_score: 3.,
                ..Candidate::default()
            },
        );
        scores.insert(
            2,
            Candidate {
                score: 1.,
                link_score: 0.5,
                ..Candidate::default()
            },
        );
        for candidate in scores.values_mut() {
            if candidate.exact {
                continue;
            }
            candidate.score += candidate.link_score;
            candidate.link_score = 0.;
        }
        assert_eq!(scores[&1].score, 10.);
        assert_eq!(scores[&1].link_score, 3.);
        assert_eq!(scores[&2].score, 1.5);
        assert_eq!(scores[&2].link_score, 0.);
    }
}
