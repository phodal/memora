//! Score one hop from a frozen shortlist. All relevance signals come from
//! the original search, never from previously propagated scores.
use super::*;

impl Intent {
    // An edge can match the requested relation independently of any
    // direct match on its endpoint. Opposite edges remain in previews.
    fn supports(self, incoming: bool, test: bool, typed: bool) -> bool {
        self == Self::GENERAL
            || (self.incoming() && incoming)
            || (self.has(Self::IMPLEMENTATION) && !incoming && !test)
            || (self.has(Self::TESTS) && (test || (!incoming && typed)))
    }
}

// One weighted random-walk step. Include the self-loop before
// truncating previews, so fan-out cannot multiply the seed score.
fn transition_scale(seed: f32, anchored: bool, weights: impl Iterator<Item = f32>) -> f32 {
    let seed = seed.max(0.);
    // Named anchors already retain their direct lexical score. A unit
    // self-loop avoids counting that score again against their dependencies.
    let retained = if anchored { 1. } else { 1. + seed };
    seed / (retained + weights.sum::<f32>())
}

#[derive(Clone)]
pub(super) struct Neighbor {
    pub(super) file: i64,
    pub(super) id: i64,
    pub loc: Location,
    pub incoming: bool,
    pub test: bool,
    pub(super) relevance: f32,
}

pub(super) fn typed_receiver(loc: &Location) -> bool {
    matches!(
        loc.resolution.as_deref(),
        Some("constructor" | "local_type" | "parameter_type" | "field_type")
    )
}

impl CodeIndex<'_> {
    // Literal call syntax is direct evidence even for external methods
    // without a local definition. Never invent a target for such sites.
    pub(super) fn call_sites(&self, task: &str, scores: &mut Scores) -> Result<()> {
        let mut stmt = self.db.prepare_cached(
            "SELECT DISTINCT c.caller FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=? AND c.name=?",
        )?;
        for (end, _) in task.match_indices('(').take(8) {
            let name = task[..end]
                .rsplit(|c: char| !c.is_alphanumeric() && c != '_')
                .next()
                .unwrap_or("");
            if name.len() < 3 {
                continue;
            }
            for row in stmt.query_map(params![self.project, name], |r| r.get::<_, i64>(0))? {
                scores.entry(row?).or_default().site = true;
            }
        }
        Ok(())
    }

    // Soft penalties only within the shortlist. A file with several
    // highly relevant definitions can still occupy multiple positions.
    pub(super) fn diversify_shortlist(
        &self,
        ranked: &mut [(f32, i64)],
        scores: &Scores,
        verified: &mut Verified,
        task: Option<&Query<'_>>,
    ) -> Result<()> {
        // A quoted call in the heading names a specific API. Similarity to
        // the surrounding problem description must not override that signal.
        let source = task
            .filter(|query| !query.quoted_call)
            .map(|query| &query.source);
        let mut evidence = HashMap::<i64, first::FileEvidence>::new();
        let mut functions = std::collections::HashSet::new();
        let mut stmt = self.db.prepare_cached(
            "SELECT f.path,f.digest,s.name,s.kind='function' FROM code_symbol s JOIN code_file f ON f.id=s.file
             WHERE f.project=? AND s.id=?",
        )?;
        let mut files = HashMap::new();
        let mut names = HashMap::new();
        let mut valid = 0;
        let mut end = 0;
        for (score, id) in ranked.iter_mut() {
            end += 1;
            let (path, hash, name, function): (String, String, String, bool) = stmt
                .query_row(params![self.project, *id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?;
            if !verify(verified, Path::new(self.project), &path, hash)? {
                continue;
            }
            if let (Some(source), Some(file)) = (&source, scores[id].file)
                && source.preferred(&path, false)
            {
                if function {
                    functions.insert(*id);
                }
                evidence
                    .entry(file)
                    .or_default()
                    .observe(*id, &scores[id], function);
            }
            let file_count = files.entry(path).or_insert(0usize);
            let name_count = names.entry(name).or_insert(0usize);
            if !scores[id].exact && scores[id].boost == 0. {
                *score /= 1.
                    + 0.16 * file_count.saturating_sub(1).min(3) as f32
                    + 0.15 * *name_count as f32;
            }
            *file_count += 1;
            *name_count += 1;
            valid += 1;
            if valid == 24 {
                break;
            }
        }
        ranked[..end].sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        if !evidence.is_empty() {
            first::prefer_function(&mut ranked[..end], scores, &evidence);
            if task.is_some_and(|q| q.intent.implementation_only_or_general()) {
                first::consensus(&mut ranked[..end], scores, &functions);
            }
        }
        Ok(())
    }

    pub(super) fn neighbors(
        &self,
        id: i64,
        verified: &mut Verified,
        scores: &Scores,
        intent: Intent,
    ) -> Result<Vec<Neighbor>> {
        // Pick the strongest valid site per endpoint and direction. A stale
        // forwarding module also invalidates an otherwise unchanged call.
        // Bind lookup keys through scalar subqueries here and in importers.
        // With STAT4, rebinding direct equality parameters can recompile the
        // whole cached statement for each seed. Keep both index seeks.
        let mut stmt=self.db.prepare_cached("WITH adjacent AS (
            SELECT caller AS endpoint,1 AS incoming,line,col,resolution,confidence,forwarded,declared FROM code_call WHERE target=(SELECT ?1)
            UNION ALL
            SELECT target,0,line,col,resolution,confidence,forwarded,declared FROM code_call WHERE caller=(SELECT ?1) AND target IS NOT NULL
        )
        SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,s.id,a.line,a.incoming,
           a.resolution,a.confidence,s.is_test,b.path,b.digest,d.path,d.digest,s.file,a.col
        FROM adjacent a JOIN code_symbol s ON s.id=a.endpoint JOIN code_file f ON f.id=s.file
        LEFT JOIN code_file b ON b.id=a.forwarded LEFT JOIN code_file d ON d.id=a.declared
        WHERE f.project=(SELECT ?2) AND s.id!=?1 ORDER BY a.confidence DESC,a.line,a.resolution,a.col")?;
        let mut rows = stmt.query(params![id, self.project])?;
        let anchored = scores.get(&id).is_some_and(|c| c.identifier.is_some());
        let mut links: Vec<Neighbor> = Vec::new();
        let mut positions = HashMap::<(i64, bool), usize>::new();
        let root = Path::new(self.project);
        'site: while let Some(r) = rows.next()? {
            let next = r.get(6)?;
            let incoming: bool = r.get(8)?;
            for (i, hash) in [(0, 5), (12, 13), (14, 15)] {
                if let Some(path) = r.get_ref(i)?.as_str_or_null()?
                    && !verify(verified, root, path, r.get(hash)?)?
                {
                    continue 'site;
                }
            }
            let site = crate::CallSite {
                line: r.get::<_, i64>(7)? as usize,
                col: r.get::<_, i64>(17)? as usize,
                resolution: r.get(9)?,
                confidence: r.get(10)?,
            };
            // Verify each site before attaching it. Rank and expand the endpoint once.
            if let Some(&i) = positions.get(&(next, incoming)) {
                links[i].loc.call_sites.push(site);
                continue;
            }
            positions.insert((next, incoming), links.len());
            let mut loc = location(r)?;
            loc.call_line = Some(site.line);
            loc.call_sites.push(site);
            let confidence: f32 = r.get(10)?;
            loc.resolution = Some(r.get(9)?);
            loc.confidence = Some(confidence);
            let test = r.get::<_, bool>(11)? || super::source::test_path(&loc.path);
            let direct = scores.get(&next).map_or(0., |c| c.score.max(0.));
            let support = intent.supports(incoming, test, typed_receiver(&loc));
            // When a question names a symbol, callers often have a strong
            // lexical match solely because they spell its name. Keep their
            // direct rank, but route the seed only along requested edges.
            let relevance = if anchored && !support {
                0.
            } else {
                confidence * (direct + f32::from(support))
            };
            links.push(Neighbor {
                id: next,
                file: r.get(16)?,
                loc,
                incoming,
                test,
                relevance,
            });
        }

        links.sort_by(|a, b| {
            b.relevance
                .total_cmp(&a.relevance)
                .then_with(|| {
                    b.loc
                        .confidence
                        .unwrap_or_default()
                        .total_cmp(&a.loc.confidence.unwrap_or_default())
                })
                .then(a.id.cmp(&b.id))
                .then(a.incoming.cmp(&b.incoming))
        });
        Ok(links)
    }

    pub(super) fn expand_calls(
        &self,
        scores: &mut Scores,
        verified: &mut Verified,
        intent: Intent,
        previews: &mut HashMap<i64, Vec<Neighbor>>,
        prose: Option<&str>,
        ranked_links: &mut HashMap<i64, Vec<Neighbor>>,
    ) -> Result<()> {
        let mut seeds = scores
            .iter()
            .map(|(&id, c)| (c.score, id))
            .collect::<Vec<_>>();
        seeds.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        if let Some(task) = prose
            && !intent.has(Intent::CALLERS)
            && !intent.has(Intent::TESTS)
        {
            self.expand_dependencies(task, &seeds, scores, verified)?;
        }
        // Test seeds have a separate budget so they never evict production seeds.
        let mut test_budget = 4usize;
        let seed_limit = 24;
        #[cfg(feature = "partial-bench")]
        let seed_limit = if self.partial.wide_graph {
            4 * seed_limit
        } else {
            seed_limit
        };
        // Batched metadata and visibility checks only. Apply the original
        // ordered expansion one seed at a time, refilling skipped slots.
        let mut stmt = self.db.prepare_cached(
            "SELECT f.path,s.qualified,f.digest,s.is_test,
             EXISTS(SELECT 1 FROM code_import i WHERE i.target=s.file AND i.original IN (s.name,'*') AND i.local!='*')
             FROM json_each(?1) j LEFT JOIN code_symbol s ON s.id=j.value
             LEFT JOIN code_file f ON f.id=s.file AND f.project=?2 ORDER BY j.key")?;
        let mut count = 0;
        for group in seeds.chunks(seed_limit) {
            let ids = group.iter().map(|(_, id)| *id).collect::<Vec<_>>();
            let metadata = stmt
                .query_map(params![serde_json::to_string(&ids)?, self.project], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<bool>>(3)?,
                        r.get::<_, bool>(4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            verified
                .allowed
                .prime(metadata.iter().filter_map(|m| m.0.as_deref()))?;
            for (&(score, id), (path, name, hash, test, imports)) in group.iter().zip(metadata) {
                let (Some(path), Some(name), Some(hash), Some(test)) = (path, name, hash, test)
                else {
                    return Err(rusqlite::Error::QueryReturnedNoRows.into());
                };
                if !verify(verified, Path::new(self.project), &path, hash)? {
                    continue;
                }
                let mut timer = crate::IndexTimer::start();
                if imports {
                    self.expand_importers(id, &path, score, scores, verified)?;
                }
                timer.lap("expand.importers", 1);
                let from_test = test && intent == Intent::IMPLEMENTATION;
                if from_test && (prose.is_none() || test_budget == 0) {
                    continue;
                }
                let mut links = self.neighbors(id, verified, scores, intent)?;
                if from_test {
                    links.retain(|link| {
                        !link.incoming
                            && !link.test
                            && link.loc.resolution.as_deref().is_some_and(first::resolved)
                    });
                    // Only productive test seeds consume the budget: a test
                    // with no qualified outgoing link must not starve later
                    // useful test seeds.
                    if links.is_empty() {
                        continue;
                    }
                    test_budget -= 1;
                }
                timer.lap("expand.neighbors", links.len());
                ranked_links.insert(id, links.clone());
                let anchored = scores[&id].identifier.is_some() && intent != Intent::GENERAL;
                let scale =
                    transition_scale(score, anchored, links.iter().map(|link| link.relevance));
                // The result loop needs these same first eight verified sites
                // per direction. The ordering uses only frozen seed scores.
                let mut preview = Vec::new();
                let mut used = [0; 2];
                for link in links {
                    let side = link.incoming as usize;
                    if used[side] >= 8 {
                        continue;
                    }
                    used[side] += 1;
                    let bonus = scale * link.relevance;
                    // A resolved dependency of an explicitly named symbol
                    // remains inspectable during caller and impact searches.
                    // It gets no directional vote and ranks after scored hits.
                    let context = intent.incoming()
                        && !link.incoming
                        && !link.test
                        && anchored
                        && link.loc.resolution.as_deref().is_some_and(first::resolved);
                    if bonus <= 0. && !context {
                        preview.push(link);
                        continue;
                    }
                    let entry = scores.entry(link.id);
                    let new = matches!(entry, std::collections::hash_map::Entry::Vacant(_));
                    let c = entry.or_default();
                    c.file = Some(link.file);
                    if !c.exact && (c.link_score < bonus || new) {
                        c.link_score = bonus;
                        c.imported_from = None;
                        c.via = Some(Expansion {
                            path: path.clone(),
                            name: name.clone(),
                            call_line: link.loc.call_line.unwrap(),
                            direction: if link.incoming { "caller" } else { "callee" },
                            resolution: link.loc.resolution.clone().unwrap(),
                            confidence: link.loc.confidence.unwrap(),
                        });
                    }
                    preview.push(link);
                }
                // The restricted set above is only for scoring. Materialize
                // the full verified caller/callee preview if this test is returned.
                if !from_test {
                    previews.insert(id, preview);
                }
                count += usize::from(!from_test);
                if count == seed_limit {
                    return Ok(());
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_roles_only_support_verified_edges() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let files = [
            ("api.rs", "fn entry() { store(); }"),
            ("storage.rs", "fn store() {}"),
            ("suite.rs", "#[test] fn exercise() { entry(); }"),
        ];
        for (i, (path, src)) in files.iter().enumerate() {
            std::fs::write(root.join(path), src)?;
            db.execute(
                "INSERT INTO code_file(id,project,path,digest) VALUES(?,?,?,?)",
                params![i as i64 + 1, root.to_str().unwrap(), path, digest(src)],
            )?;
        }
        db.execute_batch("
            INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls,is_test)
            VALUES (1,1,'entry','entry','function',1,1,'','[]',0),
                   (2,2,'store','store','function',1,1,'','[]',0),
                   (3,3,'exercise','exercise','function',1,1,'','[]',1);
            INSERT INTO code_call(caller,name,receiver,line,target,resolution,confidence)
            VALUES (1,'store','',1,2,'explicit_import',1.0),
                   (3,'entry','',1,1,'explicit_import',1.0);")?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        let supported = |task: &str| -> Result<Vec<i64>> {
            let mut verified = Verified::new(files.iter().map(|(p, _)| p.to_string()).collect());
            let links =
                index.neighbors(1, &mut verified, &Scores::new(), Query::parse(task).intent)?;
            Ok(links
                .into_iter()
                .filter(|e| e.relevance > 0.)
                .map(|e| e.id)
                .collect())
        };
        assert_eq!(supported("只看实现，不要测试。")?, [2]);
        assert_eq!(supported("Show tests, not implementation")?, [3]);
        assert_eq!(supported("实现和测试")?, [2, 3]);
        assert_eq!(supported("Implementation and tests")?, [2, 3]);
        assert_eq!(supported("Callers and impact")?, [3]);
        assert_eq!(supported("查看调用方和影响")?, [3]);
        assert_eq!(supported("查看被调用者")?, [2]);
        db.execute("UPDATE code_call SET confidence=0.5 WHERE target=2", [])?;
        let mut verified = Verified::new(files.iter().map(|(p, _)| p.to_string()).collect());
        db.execute("UPDATE code_symbol SET is_test=0 WHERE id=3", [])?;
        let tied = index.neighbors(1, &mut verified, &Scores::new(), Intent::TESTS)?;
        assert!(tied.iter().all(|link| link.relevance == 0.));
        assert_eq!(tied[0].id, 3);
        std::fs::write(root.join("suite.rs"), "// stale")?;
        assert_eq!(supported("实现和测试")?, [2]);
        Ok(())
    }

    #[test]
    fn walk_conserves_seed_mass_across_competing_links() {
        for seed in [0., 0.01, 1., 20.] {
            for degree in [0, 1, 8, 100] {
                let weights = (0..degree).map(|i| 1. / (i + 1) as f32);
                for anchored in [false, true] {
                    let scale = transition_scale(seed, anchored, weights.clone());
                    let transfer = weights.clone().map(|w| w * scale).sum::<f32>();
                    let retained = if anchored { scale } else { (1. + seed) * scale };
                    assert!(transfer <= seed);
                    assert!((retained + transfer - seed).abs() <= 1e-5);
                }
            }
        }
        let single = transition_scale(1., false, [1.].into_iter());
        let multiple = transition_scale(1., false, [1., 1.].into_iter());
        assert!(single > multiple);
        assert_eq!(single, transition_scale(1., false, [0., 1.].into_iter()));
    }

    #[test]
    fn graph_support_follows_the_direction_of_the_requested_relationship() {
        for kind in [Intent::CALLERS, Intent::IMPACT] {
            assert!(kind.supports(true, false, false));
            assert!(!kind.supports(false, false, false));
        }
        assert!(Intent::IMPLEMENTATION.supports(false, false, false));
        assert!(!Intent::IMPLEMENTATION.supports(false, true, false));
        assert!(Intent::TESTS.supports(true, true, false));
        assert!(Intent::TESTS.supports(false, false, true));
        assert!(!Intent::TESTS.supports(true, false, true));
        assert!(Intent::GENERAL.supports(false, false, false));
        assert!(Intent::GENERAL.supports(true, false, false));
        let mixed = Intent::detect("Callers, implementation and tests");
        assert!(mixed.supports(true, false, false));
        assert!(mixed.supports(false, false, false));
        assert!(mixed.supports(true, true, false));
        assert!(!Intent::detect("只看实现，不要测试。").supports(true, true, false));
    }
}
