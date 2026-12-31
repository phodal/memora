//! Explicit five-stage pipeline backing [`CodeIndex::search`]:
//! `QueryPlan` -> `Recall` -> `GraphExpand` -> `VerifyAndRank` -> `Materialize`.
use super::{
    CodeIndex, Dispatch, Goal, Hint, Hit, Intent, Location, Query, Reference, Results, Scores,
    Verified, aggregate, bilingual::Branch, expand::Neighbor, file_rank, first, fusion, han,
    literal, location, offline, qualified_method, query as lexical_query, recall, routing, verify,
    visible_sources,
};
#[cfg(feature = "local-model")]
use super::{Pending, digest, read, visible};
use crate::tree::visibility::Visibility;
use anyhow::Result;
#[cfg(feature = "local-model")]
use anyhow::ensure;
use rusqlite::{OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(super) struct QueryPlan<'a> {
    pub(super) query: Query<'a>,
    pub(super) limit: usize,
    pub(super) automatic: bool,
    pub(super) exact: bool,
    pub(super) intent: Intent,
    pub(super) prose: bool,
    pub(super) goal: Goal<'a>,
}

impl QueryPlan<'_> {
    fn retrieval(&self) -> &str {
        self.query.retrieval.trim()
    }
}

pub(super) struct RecallState<'a> {
    pub(super) plan: QueryPlan<'a>,
    quantity_chunks: Vec<super::quantity::Passage>,
    pub(super) scores: Scores,
    pub(super) ranks: HashMap<i64, usize>,
    pub(super) fusion: fusion::Fusion,
    pub(super) pending_phrases: HashSet<i64>,
    #[cfg(feature = "local-model")]
    pub(super) vector: Option<memora_model::Unit>,
    pub(super) semantic: bool,
    pub(super) confidence: f32,
    pub(super) offline: bool,
    pub(super) summaries: bool,
    pub(super) verified: Verified,
}

pub(super) struct ExpandedState {
    pub(super) previews: HashMap<i64, Vec<Neighbor>>,
    pub(super) dispatches: Vec<Dispatch>,
}

pub(super) struct RankedState {
    pub(super) ranked: Vec<(f32, i64)>,
    pub(super) scored_symbols: Vec<i64>,
    pub(super) guards: Vec<i64>,
    pub(super) previews: HashMap<i64, Vec<Neighbor>>,
    pub(super) dispatches: Vec<Dispatch>,
    pub(super) preferred: Option<(i64, &'static str)>,
    pub(super) behavior: Option<i64>,
}

impl CodeIndex<'_> {
    pub(super) fn run_search_pipeline(
        &self,
        raw_task: &str,
        limit: usize,
        semantic: bool,
        hints: &[Hint],
        branch: Option<Branch<'_>>,
        #[cfg(feature = "local-model")] pending: Option<Pending<'_>>,
    ) -> Result<Results> {
        let mut timer = crate::IndexTimer::start();
        let query = Query::parse(raw_task);
        let task = query.retrieval.trim();
        if !self.has_index()? {
            let paths = visible_sources(self.project, false)?;
            timer.lap("search.visible", paths.len());
            let result = literal::search(Path::new(self.project), &paths, task, limit);
            timer.lap("search.literal", paths.len());
            return result;
        }
        // Let SQLite read the vector pages directly. This hint only affects
        // this connection. Keep the caller's existing mapping if configured.
        #[cfg(all(feature = "local-model", target_pointer_width = "64"))]
        if semantic
            && self.db.is_autocommit()
            && matches!(
                self.db
                    .query_row("PRAGMA main.mmap_size", [], |r| r.get::<_, i64>(0)),
                Ok(0)
            )
        {
            let _ = self
                .db
                .query_row("PRAGMA main.mmap_size=536870912", [], |_| Ok(()));
        }
        // MCP requests semantic search even on lexical-only indexes. Only
        // automatic vector routing may visit modules across the whole tree.
        let automatic = semantic && self.automatic()?;
        // Pin the revision, both posting lookups and hydrated graph to one
        // snapshot. Keep automatic embedding scheduling on its original path.
        #[cfg(feature = "maxscore")]
        let lexical_snapshot =
            if self.lexical_accelerator().is_some() && !automatic && self.db.is_autocommit() {
                Some(rusqlite::Transaction::new_unchecked(
                    self.db,
                    rusqlite::TransactionBehavior::Deferred,
                )?)
            } else {
                None
            };

        let mut recalled = self.stage_recall(
            query,
            limit,
            semantic,
            automatic,
            hints,
            branch,
            &mut timer,
            #[cfg(feature = "local-model")]
            pending,
        )?;
        let expanded = self.stage_graph_expand(&mut recalled, &mut timer)?;
        let ranked = self.stage_verify_and_rank(&mut recalled, expanded, &mut timer)?;
        let results = self.stage_materialize(
            &mut recalled,
            ranked,
            branch.map(|b| b.original),
            &mut timer,
        )?;

        #[cfg(feature = "maxscore")]
        if let Some(tx) = lexical_snapshot {
            tx.commit()?;
        }
        Ok(results)
    }

    #[allow(clippy::too_many_arguments)]
    fn stage_recall<'a>(
        &self,
        query: Query<'a>,
        limit: usize,
        semantic: bool,
        automatic: bool,
        hints: &[Hint],
        branch: Option<Branch<'_>>,
        timer: &mut crate::IndexTimer,
        #[cfg(feature = "local-model")] pending: Option<Pending<'_>>,
    ) -> Result<RecallState<'a>> {
        let task = query.retrieval.trim();
        // Git visibility and lexical scoring are independent. The database
        // stays on this thread. Do not open a source file or follow an alias
        // until the current tracked set and Git ignore rules allow its path.
        let mut scores = Scores::new();
        let paths = Visibility::start(Path::new(self.project), automatic)?;
        let original = branch.map(|b| b.original);
        let (q, passages) = self.recall_lexical(task, original, &mut scores, timer)?;
        let mut verified = Verified::from_visibility(paths);
        if let Some(first) = original {
            // A ticket crosses HTTP requests. Re-read the original evidence
            // against this request's fresh Git allowlist, including neighbors.
            self.validate_branch(first, &mut verified)?;
        }
        self.recall_aliases_and_hints(task, hints, &mut scores, &mut verified, timer)?;

        // An identifier can contain relationship words (e.g. a test
        // prefix). Its verified definition should expose both directions.
        let exact = scores.values().any(|c| c.exact);
        let intent = if exact { Intent::GENERAL } else { query.intent };
        let prose =
            (!literal::identifier(task) || task.chars().any(han)) && hints.is_empty() && !exact;
        if prose {
            if let Some(fields) = branch.and_then(|b| b.fields) {
                fields.apply(&mut scores);
            } else {
                self.field_votes([q.as_str()])?[0].apply(&mut scores);
            }
            timer.lap("search.fields", scores.len());
        }
        let goal = if self.expand && hints.is_empty() && !scores.values().any(|c| c.exact) {
            Goal::parse(&query)
        } else {
            Goal::default()
        };
        #[cfg(feature = "local-model")]
        let (vector, confidence, offline) = if semantic {
            match self.semantic(task, &goal, &mut scores, automatic, pending) {
                Ok(Some((q, w))) => (Some(q), w, false),
                Ok(None) => (None, 0., false),
                Err(_) => (None, 0., true),
            }
        } else {
            (None, 0., false)
        };
        #[cfg(feature = "local-model")]
        let semantic = vector.is_some();
        #[cfg(not(feature = "local-model"))]
        let (semantic, confidence, offline) = {
            let _ = semantic;
            (false, 0., false)
        };
        timer.lap("search.semantic", scores.len());
        self.identifiers(task, &mut scores)?;
        timer.lap("search.identifiers", scores.len());
        if self.expand {
            self.call_sites(task, &mut scores)?;
        }
        let mut dense = scores
            .iter()
            .filter_map(|(&id, c)| Some((id, c.similarity?)))
            .collect::<Vec<_>>();
        dense.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        #[cfg(feature = "local-model")]
        if automatic
            && !self.modules
            && let Some(q) = vector.as_ref()
        {
            self.diversify_by_module(q, &mut dense, &mut verified)?;
        }
        let ranks = dense
            .into_iter()
            .enumerate()
            .map(|(i, (id, _))| (id, i + 1))
            .collect::<HashMap<_, _>>();
        let summaries = self.modules && self.has_modules()?;
        if summaries {
            #[cfg(feature = "local-model")]
            let routes = match &vector {
                Some(q) => self.routes(q, &ranks, &mut verified)?,
                None => routing::Routes::default(),
            };
            #[cfg(not(feature = "local-model"))]
            let routes = routing::Routes::default();
            self.purposes(&q, &routes, &ranks, &mut scores)?;
        }
        timer.lap("search.routing", ranks.len());
        #[cfg(feature = "partial-bench")]
        let confidence = if semantic && self.partial.layered {
            confidence.max(0.5)
        } else {
            confidence
        };
        let mut fusion = fusion::Fusion::new(
            confidence,
            automatic
                && semantic
                && prose
                && intent.implementation_only_or_general()
                && goal.anchor.is_none(),
        );
        let pending_phrases = self.fuse(
            &query,
            &mut scores,
            &ranks,
            passages.precise,
            &mut fusion,
            limit,
        )?;
        #[cfg(feature = "partial-bench")]
        if self.partial.direct
            && let Some(q) = &vector
        {
            self.recall_modules(q, &mut scores, &mut verified)?;
        }
        timer.lap("search.merge", scores.len());
        if prose {
            self.support_enclosing_functions(&mut scores)?;
        }
        timer.lap("search.fusion", scores.len());
        let plan = QueryPlan {
            query,
            limit,
            automatic,
            exact,
            intent,
            prose,
            goal,
        };
        Ok(RecallState {
            plan,
            quantity_chunks: passages.quantity_chunks,
            scores,
            ranks,
            fusion,
            pending_phrases,
            #[cfg(feature = "local-model")]
            vector,
            semantic,
            confidence,
            offline,
            summaries,
            verified,
        })
    }

    fn recall_lexical(
        &self,
        task: &str,
        original: Option<&Results>,
        scores: &mut Scores,
        timer: &mut crate::IndexTimer,
    ) -> Result<(String, recall::Passages)> {
        let mut exact = self.db.prepare_cached(
            "SELECT s.id FROM code_symbol s CROSS JOIN code_file f ON s.file=f.id
         WHERE f.project=?1 AND (s.name=?2 OR s.qualified=?2)",
        )?;
        // A leading qualified method stays precise when followed by prose.
        // Keep the full question for passage selection and lexical recall.
        let mut words = task.split_whitespace();
        let leading = words.next().and_then(qualified_method);
        let symbol = leading.as_deref().unwrap_or(task);
        // Keep native dotted symbols and literal names ahead of normalization.
        for key in [task, symbol] {
            for id in exact.query_map(params![self.project, key], |r| r.get::<_, i64>(0))? {
                scores.entry(id?).or_default().exact = true;
            }
            if !scores.is_empty() || symbol == task {
                break;
            }
        }
        // An explicit comparison or delegation chain can request two
        // methods in one search. Do not treat ordinary prose as a name.
        if leading.is_some()
            && !scores.is_empty()
            && let Some(other) = words.next().and_then(qualified_method)
            && other != symbol
        {
            for id in exact.query_map(params![self.project, other], |r| r.get::<_, i64>(0))? {
                scores.entry(id?).or_default().exact = true;
            }
        }
        timer.lap("search.exact", scores.len());
        let q = lexical_query(task);
        let lookup = self.document_lookup()?;
        timer.record("search.lookup", lookup.label(), 1, 0);
        if !q.is_empty() {
            // Full definitions and individual passages have separate rankings.
            for (i, id) in self.definition_ids(lookup, &q)?.into_iter().enumerate() {
                scores.entry(id).or_default().lexical = Some(i + 1);
            }
        }
        if original.is_none() && offline::enabled() {
            offline::recall(self.db, self.project, task, scores)?;
        }
        timer.lap("search.definitions", scores.len());
        let passages = self.passages(task, &q, scores)?;
        timer.lap("search.passages", scores.len());
        self.substrings(task, scores)?;
        timer.lap("search.substring", scores.len());
        Ok((q, passages))
    }

    fn recall_aliases_and_hints(
        &self,
        task: &str,
        hints: &[Hint],
        scores: &mut Scores,
        verified: &mut Verified,
        timer: &mut crate::IndexTimer,
    ) -> Result<()> {
        // Locate the original definition through an explicitly imported alias.
        // Changed importers must not transfer a match to an unrelated file.
        let mut aliases = self.db.prepare_cached(
            "SELECT DISTINCT c.target,f.path,f.digest FROM code_import i
             JOIN code_file f ON f.id=i.file JOIN code_symbol s ON s.file=i.file
             JOIN code_call c ON c.caller=s.id AND c.name=i.local AND c.receiver=''
             JOIN code_symbol t ON t.id=c.target AND t.file=i.target
             WHERE f.project=? AND i.local=? AND i.original!=i.local",
        )?;
        let mut rows = aliases.query(params![self.project, task])?;
        while let Some(r) = rows.next()? {
            if verify(
                verified,
                Path::new(self.project),
                r.get_ref(1)?.as_str()?,
                r.get(2)?,
            )? {
                let candidate = scores.entry(r.get(0)?).or_default();
                candidate.identifier = Some(task.into());
                candidate.identifier_score = 2.5;
            }
        }
        timer.lap("search.aliases", scores.len());
        let mut locate = self.db.prepare_cached(
            "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file
            WHERE f.project=?1 AND (f.path=?2 OR (instr(?2,'/')=0 AND f.path=(
              SELECT min(path) FROM code_file WHERE project=?1 AND (path=?2 OR substr(path,-length(?2)-1)='/'||?2)
              HAVING count(*)=1)))
            AND ?3 BETWEEN s.first_line AND s.last_line
            ORDER BY s.last_line-s.first_line LIMIT 1",
        )?;
        for hint in hints {
            for id in locate.query_map(params![self.project, hint.path, hint.line as i64], |r| {
                r.get::<_, i64>(0)
            })? {
                let entry = scores.entry(id?).or_default();
                entry.boost = entry.boost.max(hint.weight.clamp(0., 1.));
                let reference = Reference {
                    occurrence: hint.occurrence,
                    line: hint.line,
                };
                if !entry.references.contains(&reference) {
                    entry.references.push(reference);
                }
            }
        }
        timer.lap("search.hints", hints.len());
        Ok(())
    }

    fn stage_graph_expand(
        &self,
        state: &mut RecallState<'_>,
        timer: &mut crate::IndexTimer,
    ) -> Result<ExpandedState> {
        // Prior alias, ticket or module checks may already have joined Git.
        // Propagate listing errors even if the search returns no candidates.
        state.verified.allowed.wait()?;
        timer.lap("search.allowlist", state.verified.allowed.len());
        let task = state.plan.retrieval().to_owned();
        let mut previews = HashMap::new();
        let mut ranked_links = HashMap::new();
        if self.expand {
            self.expand_calls(
                &mut state.scores,
                &mut state.verified,
                state.plan.intent,
                &mut previews,
                state.plan.prose.then_some(task.as_str()),
                &mut ranked_links,
            )?;
        }
        timer.lap("search.expand", state.scores.len());
        if self.expand {
            self.rank_graph(
                &mut state.scores,
                &mut state.verified,
                state.plan.intent,
                &ranked_links,
            )?;
        }
        timer.lap("search.graph_rank", state.scores.len());
        let dispatches = if self.expand {
            self.dispatches(&task, &mut state.scores, &mut state.verified)?
        } else {
            vec![]
        };
        timer.lap("search.dispatch", state.scores.len());
        Ok(ExpandedState {
            previews,
            dispatches,
        })
    }

    fn stage_verify_and_rank(
        &self,
        state: &mut RecallState<'_>,
        expanded: ExpandedState,
        timer: &mut crate::IndexTimer,
    ) -> Result<RankedState> {
        let limit = state.plan.limit;
        let prose = state.plan.prose;
        let intent = state.plan.intent;
        let semantic = state.semantic;
        let task = state.plan.retrieval().to_owned();
        let mut ranked = state
            .scores
            .iter()
            .map(|(&id, c)| (c.score + c.link_score.max(c.route_score), id))
            .collect::<Vec<_>>();
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        aggregate::promote_before_cut(&mut ranked, &state.scores, limit);
        let scored_symbols = if self.trace_ranks {
            ranked.iter().map(|&(_, id)| id).collect()
        } else {
            Vec::new()
        };
        let mut guards = state
            .fusion
            .guards(&ranked, &state.ranks, &state.scores, limit);
        timer.lap("search.sort", ranked.len());
        let mut preferred = None;
        let mut behavior = None;
        if self.expand {
            let compare = prose
                && semantic
                && !state.scores.values().any(|c| c.named)
                && !intent.incoming()
                && state.plan.goal.anchor.is_none();
            self.diversify_shortlist(
                &mut ranked,
                &state.scores,
                &mut state.verified,
                compare.then_some(&state.plan.query),
            )?;
            if compare && intent.implementation_only_or_general() {
                behavior =
                    self.prefer_behavior(&state.plan.query, &mut ranked, &mut state.verified)?;
            }
            if state.plan.goal.anchor.is_some() {
                if let Some((seed, target)) =
                    self.test_callee(&mut state.scores, &mut state.verified)?
                {
                    preferred = Some((target, "test_callee"));
                    first::promote(&mut ranked, seed);
                    first::promote(&mut ranked, target);
                }
            } else if prose
                && (intent == Intent::IMPLEMENTATION || state.plan.goal.action.is_some())
            {
                // Only a verified dispatch path can nominate an endpoint.
                let shortlist = ranked
                    .iter()
                    .take(8)
                    .map(|(_, id)| (*id, &state.scores[id]));
                let strong_action =
                    first::upper_class(shortlist.clone().filter_map(|(_, c)| c.action));
                let route = shortlist.clone().find(|(_, c)| {
                    c.endpoint
                        && (c.similarity.is_some_and(|s| s.is_finite() && s > 0.)
                            || (!semantic && intent == Intent::IMPLEMENTATION))
                });
                let focused = shortlist
                    .filter(|(_, c)| {
                        c.via.as_ref().is_some_and(|v| {
                            v.direction == "callee" && first::resolved(&v.resolution)
                        })
                    })
                    .filter(|(_, c)| strong_action.contains(c.action))
                    .max_by(|(_, a), (_, b)| a.action.unwrap().total_cmp(&b.action.unwrap()));
                if let Some((target, _)) = route.or(focused) {
                    preferred = Some((
                        target,
                        if route.is_some() {
                            "dispatch"
                        } else {
                            "action_callee"
                        },
                    ));
                    first::promote(&mut ranked, target);
                }
            }
        }
        // A quoted type or a strong passage can outweigh the soft path bonus.
        // Keep the best definition from the requested file first. The ordinary
        // result loop still rejects hidden and stale definitions.
        if prose
            && preferred.is_none()
            && let Some(&(_, id)) = ranked.iter().find(|(_, id)| state.scores[id].named)
        {
            first::promote(&mut ranked, id);
        }
        // Keep explicit file requests, hints and promoted call pairs together.
        if prose && preferred.is_none() && !state.scores.values().any(|c| c.named) {
            if self.expand {
                self.traceback(&task, &mut ranked, &mut state.scores, &mut state.verified)?;
            }
            if self.expand && !intent.incoming() {
                self.heading_types(&task, &mut ranked, &mut state.scores, &mut state.verified)?;
            }
            if self.expand && limit > 1 && intent.implementation_only_or_general() {
                self.pair_declaration(&mut ranked, &mut state.scores, &mut state.verified)?;
                if limit >= 4 {
                    self.related_implementation(
                        &task,
                        &mut ranked,
                        &mut state.scores,
                        &mut state.verified,
                    )?;
                }
            }
            recall::reserve_files(&mut ranked, &state.scores, limit);
            if self.expand
                && limit >= 5
                && self.shared_type(&task, &mut ranked, &mut state.scores, &mut state.verified)?
            {
                recall::reserve_files(&mut ranked, &state.scores, limit);
            }
        }
        if prose
            && intent.has(Intent::TESTS)
            && preferred.is_none()
            && limit >= 4
            && !state.scores.values().any(|c| c.named)
        {
            recall::balance_tests(&mut ranked, &state.scores, limit);
        }
        if preferred.is_none() && behavior.is_none() && self.expand {
            fusion::restore(
                &mut ranked,
                &guards,
                &state.ranks,
                &state.pending_phrases,
                limit,
            );
            state.fusion.retain_evidence(
                &mut ranked,
                &mut guards,
                &state.ranks,
                &state.pending_phrases,
                &state.scores,
                limit,
            );
        }
        #[cfg(feature = "partial-bench")]
        if preferred.is_none()
            && behavior.is_none()
            && self.expand
            && state.fusion.shortlist_enabled()
            && !state.scores.values().any(|c| c.named)
        {
            file_rank::shortlist(&mut ranked, &state.scores, &state.ranks, limit);
        }
        aggregate::promote_before_cut(&mut ranked, &state.scores, limit);
        timer.lap("search.shortlist", ranked.len());
        Ok(RankedState {
            ranked,
            scored_symbols,
            guards,
            previews: expanded.previews,
            dispatches: expanded.dispatches,
            preferred,
            behavior,
        })
    }

    fn stage_materialize(
        &self,
        state: &mut RecallState<'_>,
        mut ranked_state: RankedState,
        original: Option<&Results>,
        timer: &mut crate::IndexTimer,
    ) -> Result<Results> {
        let limit = state.plan.limit;
        let automatic = state.plan.automatic;
        let exact = state.plan.exact;
        let intent = state.plan.intent;
        let prose = state.plan.prose;
        let semantic = state.semantic;
        let task = state.plan.retrieval().to_owned();
        let mut stmt = self.db.prepare(
            "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,s.calls
            FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=? AND s.id=?",
        )?;
        #[cfg(feature = "local-model")]
        let refine = automatic
            && semantic
            && self.refine
            && !ranked_state
                .ranked
                .iter()
                .any(|(_, id)| state.scores[id].exact);
        #[cfg(not(feature = "local-model"))]
        let refine = false;
        let width = if refine { limit.max(48) } else { limit };
        let demand = if refine {
            "(SELECT r.id FROM code_ref r WHERE r.chunk=c.id AND r.input IS NOT NULL AND c.vector IS NULL)"
        } else if automatic && semantic {
            "(SELECT r.id FROM code_ref r JOIN code_vector v ON v.id=r.input
               WHERE r.chunk=c.id AND r.wanted=0 AND v.vector IS NULL AND c.vector IS NULL)"
        } else {
            "NULL"
        };
        let mut passage = self.db.prepare_cached(&format!(
            "SELECT first_line,last_line,body,{demand} FROM code_chunk c WHERE symbol=?1
            ORDER BY (?2 BETWEEN first_line AND last_line) DESC,(id=?3) DESC, id LIMIT 1"
        ))?;
        let mut requests = Vec::new();
        let mut refs = Vec::new();
        let root = Path::new(self.project);
        let mut hits = Vec::new();
        let mut protected = Vec::new();
        let ranked_symbols = if self.trace_ranks {
            ranked_state.ranked.iter().map(|&(_, id)| id).collect()
        } else {
            Vec::new()
        };
        let scoped = prose && state.scores.values().any(|c| c.named);
        for (_, id) in ranked_state.ranked {
            let mut rows = stmt.query(params![self.project, id])?;
            let Some(row) = rows.next()? else { continue };
            let location = location(row)?;
            if state.plan.query.excluded_name(&location.name)
                || (!exact && state.plan.query.excludes(&location.path))
            {
                continue;
            }
            // An explicitly scoped lookup asks for the use in that file.
            // Do not inject a global default from a different module.
            if scoped
                && matches!(location.kind.as_str(), "constant" | "variable")
                && !state.scores[&id].named
            {
                continue;
            }
            if !verify(&mut state.verified, root, &location.path, row.get(5)?)? {
                continue;
            }
            if ranked_state.guards.contains(&id) {
                protected.push(location.clone());
            }
            // Fusion always retains the original copy of a duplicate.
            // Preserve its position in both file votes without fetching the
            // passage, summary and graph neighborhood a second time.
            if let Some(hit) = original.and_then(|r| {
                r.hits.iter().find(|h| {
                    h.location.path == location.path
                        && h.location.start == location.start
                        && h.location.name == location.name
                })
            }) {
                hits.push(hit.clone());
                if hits.len() == width {
                    break;
                }
                continue;
            }
            let mut incoming = Vec::new();
            let mut outgoing = Vec::new();
            let links = match ranked_state.previews.remove(&id) {
                Some(verified_links) => verified_links,
                None => self.neighbors(id, &mut state.verified, &state.scores, intent)?,
            };
            for link in links {
                let group = if link.incoming {
                    &mut incoming
                } else {
                    &mut outgoing
                };
                if group.len() < 8 {
                    group.push(link.loc);
                }
            }
            let branch_line = ranked_state
                .dispatches
                .iter()
                .find(|p| {
                    p.dispatcher.path == location.path
                        && p.dispatcher.start == location.start
                        && p.dispatcher.name == location.name
                })
                .map(|p| p.branch_line as i64);
            let c = state.scores.get_mut(&id).unwrap();
            let focus = c
                .references
                .first()
                .map(|r| r.line as i64)
                .or(branch_line)
                .or_else(|| {
                    c.via
                        .as_ref()
                        .filter(|via| via.direction == "caller" && (c.exact || c.lexical.is_none()))
                        .map(|via| via.call_line as i64)
                });
            let best = if c.exact {
                None
            } else if c.literal > 0
                || c.anchor_rank.is_some()
                || c.lexical <= state.ranks.get(&id).copied()
            {
                c.lexical_chunk.or(c.semantic_chunk)
            } else {
                c.semantic_chunk.or(c.lexical_chunk)
            };
            let (start, end, snippet, request) =
                passage.query_row(params![id, focus, best], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get(2)?,
                        r.get::<_, Option<i64>>(3)?,
                    ))
                })?;
            if refine {
                refs.push(request);
            } else if hits.len() < 8
                && let Some(id) = request
            {
                requests.push(id);
            }
            let opening_lines = self.opening_lines(id, &location, start as usize)?;
            hits.push(Hit {
                opening_lines,
                location,
                purpose: if state.summaries {
                    self.synopsis(id)?
                } else {
                    None
                },
                snippet,
                snippet_start: start as usize,
                snippet_end: end as usize,
                calls: serde_json::from_str(&row.get::<_, String>(6)?)?,
                callers: incoming,
                callees: outgoing,
                expanded_from: c.via.take(),
                imported_from: c.imported_from.take(),
                implementation_basis: ranked_state
                    .preferred
                    .or(ranked_state.behavior.map(|id| (id, "behavior")))
                    .filter(|(target, _)| *target == id)
                    .map(|(_, basis)| basis),
                identifier: c.identifier.take(),
                lexical_rank: c.lexical,
                similarity: c.similarity,
                references: std::mem::take(&mut c.references),
            });
            if hits.len() == width {
                break;
            }
        }
        timer.lap("search.results", hits.len());
        #[cfg(feature = "local-model")]
        if refine && let Some(q) = &state.vector {
            let _ = self.refine_hits(&mut hits, &refs, q);
            hits.truncate(limit);
            let allowed = visible(self.project)?.into_iter().collect::<HashSet<_>>();
            for (path, hash) in &state.verified.checked {
                if let Some(hash) = hash {
                    ensure!(
                        allowed.contains(path)
                            && read(root, path)?.is_some_and(|src| digest(&src) == *hash),
                        "source changed during refinement"
                    );
                }
            }
        }
        if !requests.is_empty() {
            // Inference and its scheduling must never block the foreground.
            let _ = self.request_bodies(&requests);
        }
        timer.lap("search.request", requests.len());
        if !state.scores.values().any(|c| c.exact) {
            self.add_documents(&task, limit, &mut state.verified, &mut hits)?;
        }
        if self.expand
            && prose
            && ranked_state.preferred.is_none()
            && !state.scores.values().any(|c| c.named)
            && intent.implementation_only_or_general()
            && let Some(hit) = self.assignment(&state.plan.query, &mut state.verified)?
        {
            // A verified declaration can lead its own references. Keep
            // unrelated results and the declaration's metadata intact.
            let referenced = hits.first().is_some_and(|h| {
                h.snippet
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|word| word == hit.location.name)
            });
            let pos = hits.iter().position(|h| {
                h.location.path == hit.location.path && h.location.start == hit.location.start
            });
            if let Some(i) = pos {
                if referenced {
                    hits[..=i].rotate_right(1);
                }
            } else {
                hits.insert(usize::from(!hits.is_empty() && !referenced), hit);
                hits.truncate(limit);
            }
        }
        if self.expand && prose && semantic && !scoped && limit >= 6 && !intent.incoming() {
            // The evidence planner ranks additions together with all original hits.
            let capacity = if self.evidence_pool { limit + 2 } else { limit };
            self.companions(
                &state.plan.query,
                &mut hits,
                &mut state.verified,
                capacity,
                &protected,
            )?;
        }
        // Only reorder verified hits, after all membership decisions.
        if automatic
            && semantic
            && self.expand
            && prose
            && !scoped
            && ranked_state.preferred.is_none()
            && ranked_state.behavior.is_none()
            && !intent.has(Intent::TESTS)
            && !intent.has(Intent::IMPACT)
            && !state.scores.values().any(|c| c.named)
            && (std::env::var("MEMORA_PARTIAL_FUSION").as_deref() == Ok("files")
                || (cfg!(feature = "partial-bench")
                    && std::env::var("MEMORA_PARTIAL_FUSION").as_deref() == Ok("shortlist")))
        {
            let width = limit.min(hits.len());
            file_rank::rank(&task, &mut hits[..width]);
        }
        if !exact && !state.plan.query.excluded_languages.is_empty() {
            hits.retain(|hit| !state.plan.query.excludes(&hit.location.path));
        }
        if prose
            && semantic
            && !exact
            && !scoped
            && ranked_state.preferred.is_none()
            && ranked_state.behavior.is_none()
            && state.plan.goal.anchor.is_none()
            && intent.implementation_only_or_general()
            && !state.scores.values().any(|c| c.exact)
        {
            first::prefer_nested(&mut hits);
        }
        // Explicit targets, exclusions and execution constraints are final.
        state
            .plan
            .query
            .resolve(&mut hits, root, &state.verified.checked)?;
        timer.lap("search.documents", hits.len());
        let mut stale = state
            .verified
            .checked
            .iter()
            .filter(|(_, valid)| valid.is_none())
            .map(|(path, _)| path.clone())
            .collect::<Vec<_>>();
        stale.sort();
        Ok(Results {
            hits,
            literal_only: false,
            dispatches: ranked_state.dispatches,
            semantic,
            offline: state.offline,
            stale,
            project: self.project.to_owned(),
            full_semantic_weight: semantic && state.confidence >= 1.,
            checked: std::mem::take(&mut state.verified.checked),
            quantity_chunks: std::mem::take(&mut state.quantity_chunks),
            scored_symbols: ranked_state.scored_symbols,
            ranked_symbols,
            #[cfg(feature = "partial-bench")]
            dense_ranks: std::mem::take(&mut state.ranks),
        })
    }

    // Keep entry guards separate from a later match, preserving snippet offsets.
    fn opening_lines(
        &self,
        symbol_id: i64,
        location: &Location,
        snippet_start: usize,
    ) -> Result<Vec<String>> {
        let mut opening_lines = Vec::new();
        if location.kind == "function" && location.start < snippet_start {
            let mut opening = self.db.prepare_cached(
                "SELECT body FROM code_chunk WHERE symbol=?1 AND first_line=?2 ORDER BY id LIMIT 1",
            )?;
            if let Some(body) = opening
                .query_row(params![symbol_id, location.start as i64], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?
            {
                let mut remaining = 320;
                for line in body.lines().take(4.min(snippet_start - location.start)) {
                    if line.len() > remaining {
                        break;
                    }
                    remaining -= line.len();
                    opening_lines.push(line.to_owned());
                }
            }
        }
        Ok(opening_lines)
    }
}
