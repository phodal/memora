//! Only opted-in conditions and their approved wording may be scored on
//! loopback. The model never decides conflicts or permissions.
use super::{
    Channel, Rule, actions, cache, coverage, facets,
    queries::{Inputs, Script, question, script},
    second,
    vectors::{self, Focus},
};
use memora_model::Unit;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

const MAX_SHARED: usize = 3;
pub(super) const MAX_CONDITIONS: usize = 24;
pub(super) const MIN_COSINE: f32 = 0.62;

fn topic(rule: &Rule) -> String {
    if rule.topic.is_empty() {
        &rule.condition
    } else {
        &rule.topic
    }
    .to_lowercase()
}

// Decide precedence on all eligible grants, before matching. Splitting a task
// into several narrower searches must not unblock conflicting alternatives.
#[derive(Default)]
pub(crate) struct Decision {
    grouped: bool,
    summary: Option<String>,
    alternative: Option<String>,
}

impl Decision {
    pub(crate) fn consider(&mut self, grouped: bool, summary: &str) {
        if self.summary.is_none() || (grouped && !self.grouped) {
            self.summary = Some(summary.to_owned());
            self.grouped = grouped;
            self.alternative = None;
        } else if grouped == self.grouped && self.summary.as_deref() != Some(summary) {
            self.alternative.get_or_insert_with(|| summary.to_owned());
        }
    }

    pub(crate) fn overridden(&self, grouped: bool) -> bool {
        self.grouped && !grouped
    }

    pub(crate) fn disputed(&self) -> bool {
        self.alternative.is_some()
    }

    // Only shown to the local reviewer alongside the summary being reviewed.
    #[cfg(feature = "workbench")]
    pub(crate) fn compare_with(&self, current: &str) -> Option<&str> {
        self.summary
            .as_deref()
            .filter(|s| *s != current)
            .or(self.alternative.as_deref())
    }
}

pub(super) fn resolve(rules: &[Rule]) -> (impl Iterator<Item = &Rule>, bool) {
    let mut topics = BTreeMap::<String, Decision>::new();
    for rule in rules {
        topics
            .entry(topic(rule))
            .or_default()
            .consider(rule.group, &rule.content);
    }
    let disputed = topics.values().any(Decision::disputed);
    let resolved = rules.iter().filter(move |r| {
        let decision = &topics[&topic(r)];
        !decision.disputed() && !decision.overridden(r.group)
    });
    (resolved, disputed)
}

pub(super) struct Matches {
    pub chosen: Vec<Rule>,
    pub complete: bool,
    pub checked_pair: bool,
    pub indexed: bool,
}

pub(super) fn choose(
    service: &crate::MemoraService,
    channel: Channel,
    rules: &[Rule],
    task: &str,
    semantic: bool,
) -> Matches {
    // rank deliberately keeps exact hits when inference is skipped or fails.
    // A missing semantic result in that case is not a confirmed miss.
    let mut checked_pair = false;
    let mut all_indexed = false;
    let mut completed = !semantic || !rules.iter().any(|r| r.semantic);
    let (resolved, disputed) = resolve(rules);
    // A sensitive prefix must never be dropped before the privacy gate.
    let requested = super::queries::requested(task);
    let task = if requested.len() < task.len() && !memora_storage::sensitive(task) {
        requested
    } else {
        task
    };
    let chosen = rank(resolved, task, semantic, |pending, no_exact| {
        let db = service.connection();
        let settings = memora_model::Settings::read(db)?;
        // Only collapse response-only variants after exact matching,
        // sensitivity and size checks. Exact hits change the pending set
        // and disable reranking, so keep their full cache identity.
        let score_key = if no_exact && task.len() <= 512 {
            question(task)
        } else {
            task
        };
        let key = cache::key(service.project(), channel, rules, score_key, &settings);
        let indexed = no_exact && task.len() <= 512 && facets::applicable(score_key);
        if let Some((scores, pair, mask)) = service.shared_scores.get(key)
            && mask.is_none_or(|bits| {
                facets::scan(db, &settings, pending, None).unwrap_or_default() == bits
            })
        {
            all_indexed = indexed && mask.unwrap_or_default().count_ones() as usize == rules.len();
            checked_pair = pair;
            completed = true;
            return Ok(scores);
        }
        let mut lookup = facets::Lookup {
            db,
            settings: &settings,
            rules: pending,
            ready: None,
        };
        let (scores, complete, pair) = score(task, no_exact, indexed, &mut lookup)?;
        all_indexed =
            indexed && lookup.ready.unwrap_or_default().count_ones() as usize == rules.len();
        completed = complete;
        if complete {
            checked_pair = pair;
            service
                .shared_scores
                .insert(key, &scores, pair, lookup.ready);
        }
        Ok(scores)
    });
    let complete = completed && !disputed;
    Matches {
        indexed: all_indexed,
        checked_pair: checked_pair
            && complete
            && chosen.len() == 1
            && rules.iter().all(|r| r.semantic),
        chosen,
        complete,
    }
}

fn rank<'a>(
    rules: impl Iterator<Item = &'a Rule>,
    task: &str,
    semantic: bool,
    infer: impl FnOnce(&[&Rule], bool) -> anyhow::Result<Vec<f32>>,
) -> Vec<Rule> {
    let lower = task.to_lowercase();
    let mut hits: Vec<(&Rule, f32)> = vec![];
    let mut pending = vec![];
    let mut exact = BTreeSet::new();
    for rule in rules {
        let term = rule.condition.to_lowercase();
        if lower.match_indices(&term).any(|(start, _)| {
            let boundary = |c: char| c.is_ascii_alphanumeric();
            !term.is_ascii()
                || (!lower[..start].ends_with(boundary)
                    && !lower[start + term.len()..].starts_with(boundary))
        }) {
            exact.insert(&rule.content);
            hits.push((rule, 2.0));
        } else if semantic && rule.semantic {
            pending.push(rule);
        }
    }
    // Exact matches on independent topics rank ahead of inferred matches.
    // Never send redundant candidates to the model.
    pending.retain(|r| !exact.contains(&r.content));
    if exact.len() < MAX_SHARED
        && !pending.is_empty()
        && pending.len() <= MAX_CONDITIONS
        && task.len() <= 4096
        && !memora_storage::sensitive(task)
        && let Ok(scores) = infer(&pending, exact.is_empty())
    {
        hits.extend(
            pending
                .into_iter()
                .zip(scores)
                .filter(|(_, score)| *score >= MIN_COSINE),
        );
    }
    hits.sort_by(|(a, x), (b, y)| {
        y.total_cmp(x)
            .then_with(|| b.group.cmp(&a.group))
            .then(a.id.cmp(&b.id))
    });
    let mut seen = BTreeSet::new();
    hits.into_iter()
        .filter(|(r, _)| seen.insert(&r.content))
        .take(MAX_SHARED)
        .map(|(r, _)| r.clone())
        .collect()
}

fn score(
    task: &str,
    no_exact: bool,
    indexed: bool,
    lookup: &mut facets::Lookup<'_>,
) -> anyhow::Result<(Vec<f32>, bool, bool)> {
    let (db, settings, pending) = (lookup.db, lookup.settings, lookup.rules);
    let start = Instant::now();
    let allow_second = no_exact && task.len() <= 512;
    let task = if task.len() <= 512 {
        question(task)
    } else {
        task
    };
    let english = pending.iter().any(|r| r.english());
    let inputs = Inputs::new(task, english);
    let context = if english {
        inputs.mixed_context()
    } else {
        None
    };
    let mut texts = inputs.raw.clone();
    texts.extend(context.as_deref());
    let (queries, conditions, probe) = vectors::encode(db, settings.embedding, &texts, pending)?;
    let (raw, contextual) = queries.split_at(inputs.raw.len());
    let mut primary = Vec::with_capacity(pending.len());
    let mut pools: Vec<_> = raw.iter().map(|_| second::Pool::default()).collect();
    let mut clauses: Vec<_> = if allow_second
        && pending.len() > 1
        && raw.len() >= inputs.sentence_count + 2
        && !super::queries::excluded(task)
    {
        raw.iter()
            .skip(inputs.sentence_count)
            .map(|_| coverage::Clause::default())
            .collect()
    } else {
        Vec::new()
    };
    // An isolated action from a client is eligible too. A background
    // clause in a longer question must be requested independently.
    let event_scope = if !allow_second || !conditions.iter().any(|terms| terms.event.is_some()) {
        None
    } else if raw.len() == 1 && !super::queries::excluded(task) {
        Some(0)
    } else {
        super::queries::asks_separately(task).then_some(inputs.sentence_count)
    };
    let extend = allow_second && !super::queries::excluded(task);
    let leading_action = extend && actions::asks_about_action(task);
    let intents = if extend && pending.iter().any(|r| script(&r.content) == Script::Han) {
        inputs
            .raw
            .iter()
            .map(|text| super::english::Intent::classify(task, text))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut scores: Vec<_> = pending
        .iter()
        .zip(&conditions)
        .enumerate()
        .map(|(index, (rule, terms))| {
            let mut best = 0f32;
            let focus = vectors::focus(&rule.content);
            for (i, (query, text)) in raw.iter().zip(&inputs.raw).enumerate() {
                let cross = across_languages(text, &rule.content);
                let signals = similarities(query, &terms.original);
                if i == 0 {
                    primary.push(signals);
                }
                let fragment = i >= inputs.sentence_count;
                let mut score = standalone(signals, cross, fragment);
                if score < MIN_COSINE
                    && cross
                    && intents.get(i).is_some_and(|intent| {
                        intent.supports(signals, &rule.content, || {
                            terms
                                .event
                                .as_ref()
                                .map(|pair| pair.each_ref().map(|v| cosine(query, v)))
                        })
                    })
                {
                    score = MIN_COSINE;
                }
                let mut context = None;
                if score < MIN_COSINE
                    && (cross || (fragment && !clauses.is_empty()))
                    && let Some([frame, purpose]) = &terms.contextual
                {
                    let evidence = [cosine(query, frame), cosine(query, purpose)];
                    context = Some(evidence);
                    if cross {
                        score = corroborated(signals, evidence[0], evidence[1], focus, fragment);
                    }
                    if cross
                        && (event_scope.is_some_and(|start| i >= start)
                            || (leading_action && i == inputs.sentence_count))
                        && score < MIN_COSINE
                        && let Some(event) = &terms.event
                        && actions::completed(text)
                        && {
                            let pair = event.each_ref().map(|v| cosine(query, v));
                            actions::supports(signals, evidence[1], pair)
                                || actions::supports_result(text, signals, evidence[1], pair)
                        }
                    {
                        score = MIN_COSINE;
                    }
                    if cross
                        && score < MIN_COSINE
                        && i == 0
                        && let Some(other) = contextual.first()
                    {
                        score = mixed(
                            signals,
                            similarities(other, &terms.original),
                            evidence[0].min(cosine(other, frame)),
                        );
                    }
                }
                if fragment && !clauses.is_empty() {
                    clauses[i - inputs.sentence_count].observe(
                        signals,
                        score >= MIN_COSINE,
                        context,
                    );
                }
                if allow_second {
                    pools[i].consider(index, signals, score >= MIN_COSINE);
                }
                best = best.max(score);
            }
            best
        })
        .collect();
    for (clause, rule) in coverage::promotions(&clauses) {
        scores[rule] = scores[rule].max(MIN_COSINE);
        // A runner-up in this clause is not an independent missing topic.
        pools[inputs.sentence_count + clause].covered = true;
    }
    // Preserve multi-topic recovery. A single matching clause is often
    // the background of a question about another property.
    if indexed
        && scores.iter().filter(|&&s| s >= MIN_COSINE).count() <= 1
        && !pools
            .iter()
            .skip(inputs.sentence_count)
            .any(|pool| pool.needs_recovery(&scores))
        && let Some(choice) = lookup.decide(task, &raw[0], &probe, &conditions)
        && choice.compatible(&scores)
    {
        return Ok((choice.scores(pending.len()), true, false));
    }
    if allow_second
        && scores.iter().filter(|&&score| score >= MIN_COSINE).count() < MAX_SHARED
        && let Some(pass) = second::plan(task, &inputs, pools, &primary, pending, &scores)
    {
        let (query, pool) = match pass {
            second::Pass::Review(review) => {
                return match review.check(task, pending, settings.rerank, start, &mut scores) {
                    Ok(complete) => Ok((scores, complete, false)),
                    Err(_) => Ok((scores, false, false)),
                };
            }
            second::Pass::Recover(query, pool) => (query, pool),
        };
        match pool.confirm(pending, query, settings.rerank, start) {
            Ok(Some(index)) => scores[index] = MIN_COSINE,
            Ok(None) => (),
            // Keep first-pass results but retry a failed reranker next time.
            Err(_) => return Ok((scores, false, false)),
        }
    }
    Ok((scores, true, coverage::checked_pair(task, &clauses)))
}

pub(super) fn across_languages(query: &str, summary: &str) -> bool {
    matches!(
        (script(query), script(summary)),
        (Script::Han, Script::Latin) | (Script::Latin, Script::Han)
    )
}

pub(super) fn cosine(q: &Unit, v: &Unit) -> f32 {
    q.values().iter().zip(v.values()).map(|(x, y)| x * y).sum()
}

fn similarities(query: &Unit, terms: &[Unit; 3]) -> [f32; 3] {
    terms.each_ref().map(|term| cosine(query, term))
}

// A subphrase has lost some of its original constraints. A topic alone
// needs a stronger match, or the statement or action must also match.
fn standalone(signals: [f32; 3], cross: bool, fragment: bool) -> f32 {
    let [trigger, combined, summary] = signals;
    if fragment && trigger < 0.70 && combined.max(summary) < MIN_COSINE {
        return 0.;
    }
    similarity(signals, cross)
}

// Keep the original two-view check for abbreviations in a Han question.
fn mixed([trigger, combined, summary]: [f32; 3], [a, b, c]: [f32; 3], agreement: f32) -> f32 {
    if trigger >= 0.50 && combined >= 0.55 && summary >= 0.45 && agreement >= 0.64 {
        return agreement;
    }
    if trigger >= 0.40 && combined.min(summary) >= 0.50 && a >= 0.50 && b.min(c) >= MIN_COSINE {
        return b.min(c);
    }
    0.
}

// All signals must be from the same clause.
fn corroborated(
    [trigger, combined, summary]: [f32; 3],
    frame: f32,
    purpose: f32,
    focus: Focus,
    fragment: bool,
) -> f32 {
    // A short clause may stand alone when the approved frame and purpose
    // corroborate a match at the normal sentence threshold.
    if fragment
        && frame >= MIN_COSINE
        && purpose >= 0.55
        && similarity([trigger, combined, summary], true) >= MIN_COSINE
    {
        return frame;
    }
    if trigger >= 0.35 && combined.min(summary) >= MIN_COSINE && frame >= MIN_COSINE {
        return combined.min(summary);
    }
    // A broad parent can look like a neighboring topic. Require both the
    // full grant and its purpose to agree before using that match.
    if !fragment
        && trigger >= 0.50
        && combined >= 0.55
        && summary >= 0.45
        && frame >= 0.64
        && purpose >= 0.55
    {
        return frame;
    }
    // A temporal qualifier alone says nothing about the required action.
    // An isolated goal should add substantial information to the full rule.
    let supports = match focus {
        Focus::Event(_) => trigger >= combined && combined >= 0.50 && frame >= 0.60,
        Focus::Goal(_) => purpose >= combined.max(frame) + 0.10 && combined.max(summary) >= 0.50,
        Focus::Action(_) => summary >= trigger && combined >= 0.55,
    };
    if supports && trigger >= 0.40 && combined.min(summary) >= 0.45 && purpose >= MIN_COSINE {
        return purpose;
    }
    0.
}

fn similarity([a, b, c]: [f32; 3], cross: bool) -> f32 {
    let base = if a.min(b) < 0.5 { 0. } else { (a + b) * 0.5 };
    if !cross || base >= MIN_COSINE {
        return base;
    }
    // Cross-language paraphrases can describe the approved action without
    // translating its short trigger. Require corroboration in this sentence.
    // One of the three views must still meet the full cosine threshold.
    // A short topic can be relevant while the approved action is unrelated.
    // Withhold the extra boost if the trigger outpaces that action by > 0.10.
    if a >= 0.45 && b.min(c) >= 0.50 && (a + b + c) / 3.0 >= 0.55 && a - c <= 0.10 {
        a.max(b).max(c)
    } else {
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(id: i64, condition: &str, content: &str) -> Rule {
        Rule {
            id,
            reference: id.to_string(),
            condition: condition.into(),
            content: content.into(),
            semantic: false,
            group: false,
            topic: String::new(),
        }
    }

    #[test]
    fn precedence_is_independent_of_search_terms_and_grant_order() {
        let mut personal = rule(1, "signoff", "Use mock data");
        personal.topic = "Release".into();
        let mut team = rule(2, "release", "Use real data");
        team.group = true;
        let independent = rule(3, "review", "Check formatting");
        for mut rules in [
            vec![team.clone(), personal.clone()],
            vec![personal.clone(), team.clone()],
        ] {
            assert!(rank(resolve(&rules).0, "signoff", false, |_, _| panic!()).is_empty());
            assert_eq!(
                rank(resolve(&rules).0, "signoff release", false, |_, _| panic!()),
                [team.clone()]
            );
            rules.push(Rule {
                group: true,
                ..personal.clone()
            });
            rules.push(independent.clone());
            assert_eq!(
                rank(resolve(&rules).0, "release review", true, |_, _| panic!()),
                std::slice::from_ref(&independent)
            );
        }
    }

    #[test]
    fn independent_rules_are_deduplicated_and_bounded() {
        let rules = [
            rule(1, "one", "A"),
            rule(2, "two", "A"),
            rule(3, "three", "B"),
            rule(4, "four", "C"),
            rule(5, "five", "D"),
        ];
        let hits = rank(
            resolve(&rules).0,
            "ONE two three four five",
            false,
            |_, _| panic!(),
        );
        assert_eq!(hits.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 3, 4]);
    }

    #[test]
    fn only_unmatched_opted_in_rules_reach_the_model() {
        let semantic = |n, term, content| Rule {
            semantic: true,
            ..rule(n, term, content)
        };
        let rules = [
            rule(1, "install", "Use npm"),
            semantic(2, "install", "Use pnpm"),
            rule(3, "reply", "Answer in English"),
            semantic(4, "verify", "Use real data"),
            semantic(5, "release", "Use real data"),
            Rule {
                group: true,
                ..semantic(6, "review", "Review before merging")
            },
        ];
        let query = "release the update";
        let results = rank(resolve(&rules).0, query, true, |candidates, no_exact| {
            assert!(!no_exact);
            assert_eq!(candidates.iter().map(|r| r.id).collect::<Vec<_>>(), [6]);
            Ok(vec![0.9])
        });
        assert_eq!(results, [rules[4].clone(), rules[5].clone()]);
        let exact = &rules[4..5];
        assert_eq!(
            rank(resolve(&rules).0, query, true, |_, _| anyhow::bail!(
                "offline"
            )),
            exact
        );
        assert_eq!(
            rank(resolve(&rules).0, query, false, |_, _| panic!()),
            exact
        );
        assert_eq!(
            rank(
                resolve(&rules).0,
                "release password=private",
                true,
                |_, _| panic!()
            ),
            exact
        );
        let mut full = rules.to_vec();
        full.extend([
            rule(7, "the", "Conventional commits"),
            rule(8, "update", "Test on staging"),
        ]);
        assert_eq!(
            rank(resolve(&full).0, query, true, |_, _| panic!()).len(),
            3
        );
    }

    #[test]
    fn purpose_needs_independent_support() {
        let event = Focus::Event("starting the rollout");
        let goal = Focus::Goal("avoid repeating mistakes");
        assert!(corroborated([0.57, 0.60, 0.52], 0.61, 0.69, event, false) < MIN_COSINE);
        assert!(corroborated([0.60, 0.57, 0.48], 0.61, 0.69, event, false) >= MIN_COSINE);
        assert!(corroborated([0.42, 0.58, 0.48], 0.56, 0.64, goal, false) < MIN_COSINE);
        assert!(corroborated([0.42, 0.58, 0.48], 0.56, 0.72, goal, false) >= MIN_COSINE);
    }

    #[test]
    fn contextual_evidence_is_only_supporting_and_fragments_need_stronger_matches() {
        let neutral = [0.58, 0.59, 0.51];
        assert!(corroborated(neutral, 0.65, 0.58, Focus::Action(""), false) >= MIN_COSINE);
        assert!(corroborated(neutral, 0.65, 0.58, Focus::Action(""), true) < MIN_COSINE);
        assert!(corroborated([0.2, 0.3, 0.4], 0.9, 0.9, Focus::Action(""), false) < MIN_COSINE);
        assert!(
            corroborated([0.45, 0.57, 0.56], 0.54, 0.68, Focus::Action(""), false) >= MIN_COSINE
        );
        let broad = [0.37, 0.7, 0.68];
        assert!(corroborated(broad, 0.68, 0.46, Focus::Action(""), true) >= MIN_COSINE);
        assert!(corroborated(broad, 0.48, 0.46, Focus::Action(""), true) < MIN_COSINE);
        let short = [0.65, 0.61, 0.56];
        assert!(corroborated(short, 0.63, 0.58, Focus::Action(""), true) >= MIN_COSINE);
        assert!(corroborated(short, 0.63, 0.40, Focus::Action(""), true) < MIN_COSINE);
        let ambiguous = [0.66, 0.61, 0.55];
        assert!(standalone(ambiguous, true, false) >= MIN_COSINE);
        assert!(standalone(ambiguous, true, true) < MIN_COSINE);
    }

    #[test]
    fn bilingual_matching_needs_a_strong_view_and_corroboration() {
        let latin = "Check before deploying";
        let han = "提交前运行测试";
        assert!(across_languages(latin, han) && across_languages(han, latin));
        for other in [han, "CI", "回滚", "use npm 安装"] {
            assert!(!across_languages(han, other));
        }
        let unit = |x: f32| {
            let mut v = vec![0.; memora_model::DIM];
            v[0] = x;
            v[1] = (1.0 - x * x).sqrt();
            memora_model::Unit::new(v).unwrap()
        };
        let q = unit(1.);
        let supported = [unit(0.48), unit(0.55), unit(0.66)];
        assert!(similarity(similarities(&q, &supported), true) >= MIN_COSINE);
        assert!(similarity(similarities(&q, &supported), false) < MIN_COSINE);
        for weak in [
            [0.44, 0.56, 0.8],
            [0.6, 0.58, 0.61],
            [0.46, 0.51, 0.63],
            [0.8, 0.49, 0.75],
            [0.65, 0.58, 0.51],
        ] {
            assert!(similarity(similarities(&q, &weak.map(unit)), true) < MIN_COSINE);
        }
    }

    #[test]
    fn semantic_match_requires_both_signals_in_the_same_sentence() {
        let vector = |x: f32, y: f32| {
            let mut v = vec![0.; memora_model::DIM];
            v[0] = x;
            v[1] = y;
            memora_model::Unit::new(v).unwrap()
        };
        let queries = [vector(0., 1.), vector(1., 0.)];
        let aligned = [vector(1., 0.), vector(1., 1.), vector(1., 0.)];
        let split = [vector(1., 0.), vector(0., 1.), vector(1., 0.)];
        assert!(similarity(similarities(&queries[1], &aligned), false) > MIN_COSINE);
        for q in &queries {
            assert_eq!(similarity(similarities(q, &split), true), 0.);
        }
    }
}
