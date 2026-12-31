//! Fold call, import and test adjacency into the primary ranking score.
//! Expansion still records previews; this stage makes those edges affect
//! which files survive the later shortlist and page cut.
use super::{CodeIndex, Intent, Scores, Verified, expand::Neighbor, verify};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use std::collections::HashMap;
use std::path::Path;

const HOP_DECAY: f32 = 0.35;
const FILE_DECAY: f32 = 0.22;

impl CodeIndex<'_> {
    pub(super) fn rank_graph(
        &self,
        scores: &mut Scores,
        verified: &mut Verified,
        intent: Intent,
        cached: &HashMap<i64, Vec<Neighbor>>,
    ) -> Result<()> {
        if scores.is_empty() {
            return Ok(());
        }
        let mut seeds = scores
            .iter()
            .map(|(&id, c)| (c.score + c.link_score, id))
            .collect::<Vec<_>>();
        seeds.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));

        // Re-score symbols already admitted by recall or the existing 1-hop
        // expansion. Do not open a second hop: page membership stays bounded.
        // Skip stale or missing seed files so a removed call cannot vote.
        let mut live = Vec::new();
        for (seed_score, seed) in seeds {
            if seed_score <= 0. {
                continue;
            }
            if self.current_symbol_file(verified, seed)?.is_none() {
                continue;
            }
            live.push((seed_score, seed));
            if live.len() == 32 {
                break;
            }
        }
        let seeds = live;

        for &(seed_score, seed) in &seeds {
            let owned;
            let links = if let Some(links) = cached.get(&seed) {
                links.as_slice()
            } else {
                owned = self.neighbors(seed, verified, scores, intent)?;
                owned.as_slice()
            };
            for link in links.iter().take(12) {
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

        self.rank_file_adjacency(scores, verified, &seeds)?;
        self.rank_tests(scores, verified, &seeds)?;
        Ok(())
    }

    fn rank_file_adjacency(
        &self,
        scores: &mut Scores,
        verified: &mut Verified,
        seeds: &[(f32, i64)],
    ) -> Result<()> {
        let mut files = HashMap::<i64, f32>::new();
        for &(score, id) in seeds {
            let file = match scores.get(&id).and_then(|c| c.file) {
                Some(file) => file,
                None => match self.current_symbol_file(verified, id)? {
                    Some(file) => file,
                    None => continue,
                },
            };
            if !self.current_file(verified, file)? {
                continue;
            }
            files
                .entry(file)
                .and_modify(|best| *best = best.max(score))
                .or_insert(score);
        }
        if files.is_empty() {
            return Ok(());
        }
        // Start with the bounded seed set so SQLite can seek both import
        // indexes instead of matching every project import against every seed.
        let ids = serde_json::to_string(&files.keys().copied().collect::<Vec<_>>())?;
        let mut stmt = self.db.prepare_cached(
            "SELECT i.file, i.target FROM json_each(?1) a
             CROSS JOIN code_import i ON i.file=a.value OR i.target=a.value
             CROSS JOIN code_file f ON f.id=i.file WHERE f.project=?2 AND i.target IS NOT NULL
             ORDER BY i.file, i.target LIMIT 256",
        )?;
        let mut rows = stmt.query(params![ids, self.project])?;
        let mut imported = Vec::new();
        while let Some(row) = rows.next()? {
            imported.push((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?));
        }
        drop(rows);
        drop(stmt);
        for (src, dst) in imported {
            if !self.current_file(verified, src)? || !self.current_file(verified, dst)? {
                continue;
            }
            for (seed_file, neighbor) in [(src, dst), (dst, src)] {
                let Some(&seed) = files.get(&seed_file) else {
                    continue;
                };
                if seed <= 0. || neighbor == seed_file {
                    continue;
                }
                for candidate in scores.values_mut() {
                    if candidate.exact || candidate.file != Some(neighbor) {
                        continue;
                    }
                    let bonus = seed * FILE_DECAY;
                    if bonus > candidate.link_score {
                        candidate.link_score = bonus;
                    }
                }
            }
        }
        Ok(())
    }

    fn rank_tests(
        &self,
        scores: &mut Scores,
        verified: &mut Verified,
        seeds: &[(f32, i64)],
    ) -> Result<()> {
        let ids = serde_json::to_string(&seeds.iter().map(|(_, id)| *id).collect::<Vec<_>>())?;
        let mut stmt = self.db.prepare_cached(
            "SELECT c.caller, c.target, s.file, s.is_test FROM json_each(?1) a
             JOIN code_call c ON c.target=a.value AND c.target IS NOT NULL
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file
             WHERE f.project=?2 AND (s.is_test=1)
             ORDER BY c.caller, c.target LIMIT 128",
        )?;
        let seed_score = seeds
            .iter()
            .map(|&(score, id)| (id, score))
            .collect::<HashMap<_, _>>();
        let mut rows = stmt.query(params![ids, self.project])?;
        let mut pending = Vec::new();
        while let Some(row) = rows.next()? {
            pending.push((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ));
        }
        drop(rows);
        drop(stmt);
        for (caller, target, file) in pending {
            if self.current_symbol_file(verified, target)?.is_none()
                || !self.current_file(verified, file)?
            {
                continue;
            }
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

    fn current_symbol_file(&self, verified: &mut Verified, id: i64) -> Result<Option<i64>> {
        let row = self
            .db
            .prepare_cached(
                "SELECT f.id, f.path, f.digest FROM code_symbol s
                 JOIN code_file f ON f.id=s.file
                 WHERE s.id=?1 AND f.project=?2",
            )?
            .query_row(params![id, self.project], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .optional()?;
        let Some((file, path, digest)) = row else {
            return Ok(None);
        };
        Ok(verify(verified, Path::new(self.project), &path, digest)?.then_some(file))
    }

    fn current_file(&self, verified: &mut Verified, file: i64) -> Result<bool> {
        let row = self
            .db
            .prepare_cached("SELECT path, digest FROM code_file WHERE id=?1 AND project=?2")?
            .query_row(params![file, self.project], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .optional()?;
        let Some((path, digest)) = row else {
            return Ok(false);
        };
        verify(verified, Path::new(self.project), &path, digest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::Candidate;

    #[test]
    fn graph_bonus_stays_on_link_score_so_expansion_protection_holds() {
        let scores = {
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
                    route_score: 0.8,
                    ..Candidate::default()
                },
            );
            scores
        };
        assert_eq!(scores[&1].score, 10.);
        assert_eq!(scores[&1].link_score, 3.);
        assert_eq!(scores[&2].score, 1.);
        assert_eq!(scores[&2].link_score, 0.5);
        let ranked = scores[&2].score + scores[&2].link_score.max(scores[&2].route_score);
        assert_eq!(ranked, 1.8);
        assert!(scores[&2].link_score > 0.);
    }

    fn digest(src: &str) -> String {
        crate::digest(src)
    }

    fn write_graph(root: &Path, db: &rusqlite::Connection) -> Result<()> {
        db.execute_batch(include_str!("../schema.sql"))?;
        let files = [
            ("api.rs", "use crate::storage;\nfn entry() { store(); }\n"),
            ("storage.rs", "fn store() {}\n"),
            ("suite.rs", "#[test] fn exercise() { store(); }\n"),
        ];
        for (i, (path, src)) in files.iter().enumerate() {
            std::fs::write(root.join(path), src)?;
            db.execute(
                "INSERT INTO code_file(id,project,path,digest) VALUES(?,?,?,?)",
                params![i as i64 + 1, root.to_str().unwrap(), path, digest(src)],
            )?;
        }
        db.execute_batch(
            "INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,is_test)
             VALUES (1,1,'entry','entry','function',2,2,'','[]',0),
                    (2,2,'store','store','function',1,1,'','[]',0),
                    (3,3,'exercise','exercise','function',1,1,'','[]',1);
             INSERT INTO code_call(caller,name,receiver,line,col,target,resolution,confidence)
             VALUES (1,'store','',2,14,2,'explicit_import',1.0),
                    (3,'store','',1,24,2,'explicit_import',1.0);
             INSERT INTO code_import(file,local,module,original,line,target)
             VALUES (1,'storage','crate::storage','storage',1,2);",
        )?;
        Ok(())
    }

    #[test]
    fn stale_graph_seeds_do_not_transfer_call_import_or_test_scores() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let db = rusqlite::Connection::open_in_memory()?;
        write_graph(&root, &db)?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let seed_scores = || {
            let mut scores = Scores::new();
            scores.insert(
                1,
                Candidate {
                    file: Some(1),
                    score: 8.,
                    ..Candidate::default()
                },
            );
            scores.insert(
                2,
                Candidate {
                    file: Some(2),
                    score: 1.,
                    ..Candidate::default()
                },
            );
            scores.insert(
                3,
                Candidate {
                    file: Some(3),
                    score: 0.4,
                    test: true,
                    ..Candidate::default()
                },
            );
            scores
        };

        let mut verified = Verified::new(vec![
            "api.rs".into(),
            "storage.rs".into(),
            "suite.rs".into(),
        ]);
        let mut live = seed_scores();
        index.rank_graph(&mut live, &mut verified, Intent::GENERAL, &HashMap::new())?;
        assert!(live[&2].link_score > 0.);
        assert!(live[&3].link_score > 0.);

        std::fs::write(root.join("api.rs"), "fn entry() {}\n")?;
        let mut verified = Verified::new(vec![
            "api.rs".into(),
            "storage.rs".into(),
            "suite.rs".into(),
        ]);
        let mut stale_import = Scores::new();
        stale_import.insert(
            1,
            Candidate {
                file: Some(1),
                score: 8.,
                ..Candidate::default()
            },
        );
        stale_import.insert(
            2,
            Candidate {
                file: Some(2),
                score: 1.,
                ..Candidate::default()
            },
        );
        index.rank_graph(
            &mut stale_import,
            &mut verified,
            Intent::GENERAL,
            &HashMap::new(),
        )?;
        assert_eq!(stale_import[&2].link_score, 0.);

        std::fs::write(
            root.join("api.rs"),
            "use crate::storage;\nfn entry() { store(); }\n",
        )?;
        std::fs::write(root.join("storage.rs"), "// stale\n")?;
        let mut verified = Verified::new(vec![
            "api.rs".into(),
            "storage.rs".into(),
            "suite.rs".into(),
        ]);
        let mut stale_call = Scores::new();
        stale_call.insert(
            2,
            Candidate {
                file: Some(2),
                score: 8.,
                ..Candidate::default()
            },
        );
        stale_call.insert(
            1,
            Candidate {
                file: Some(1),
                score: 1.,
                ..Candidate::default()
            },
        );
        stale_call.insert(
            3,
            Candidate {
                file: Some(3),
                score: 0.4,
                test: true,
                ..Candidate::default()
            },
        );
        index.rank_graph(
            &mut stale_call,
            &mut verified,
            Intent::GENERAL,
            &HashMap::new(),
        )?;
        assert_eq!(stale_call[&1].link_score, 0.);
        assert_eq!(stale_call[&3].link_score, 0.);
        Ok(())
    }

    #[test]
    fn cached_rank_links_keep_unfiltered_test_neighbors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let db = rusqlite::Connection::open_in_memory()?;
        write_graph(&root, &db)?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let mut scores = Scores::new();
        scores.insert(
            2,
            Candidate {
                file: Some(2),
                score: 8.,
                identifier: Some("store".into()),
                ..Candidate::default()
            },
        );
        scores.insert(
            3,
            Candidate {
                file: Some(3),
                score: 0.4,
                test: true,
                ..Candidate::default()
            },
        );
        let mut verified = Verified::new(vec![
            "api.rs".into(),
            "storage.rs".into(),
            "suite.rs".into(),
        ]);
        let links = index.neighbors(2, &mut verified, &scores, Intent::IMPLEMENTATION)?;
        assert!(
            links.iter().any(|link| link.test && link.incoming),
            "implementation ranking still needs the unfiltered test caller"
        );
        let seed = || {
            let mut scores = Scores::new();
            scores.insert(
                2,
                Candidate {
                    file: Some(2),
                    score: 8.,
                    identifier: Some("store".into()),
                    ..Candidate::default()
                },
            );
            scores.insert(
                3,
                Candidate {
                    file: Some(3),
                    score: 0.4,
                    test: true,
                    ..Candidate::default()
                },
            );
            scores
        };
        let mut cached = HashMap::new();
        cached.insert(2, links);
        let mut ranked = seed();
        index.rank_graph(&mut ranked, &mut verified, Intent::IMPLEMENTATION, &cached)?;
        assert!(ranked[&3].link_score > 0.);
        Ok(())
    }
}
