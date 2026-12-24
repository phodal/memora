//! Explain divergence without discarding it. A classification is a hypothesis
//! about a particular constraint, never an exemption for an entire writer.
use super::invariants::{Invariant, Observation};
use super::sql::{Assignment, Update};
use super::*;

#[derive(Serialize)]
pub struct Scope {
    pub verdict: &'static str,
    pub operation: &'static str,
    pub target: &'static str,
    pub reason: &'static str,
    pub actor: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection: Option<String>,
    /// Incoming one-hop paths and the origin of the argument in each.
    pub actor_paths: Map<String, &'static str>,
    pub assignments: Set<String>,
    pub filters: Map<String, String>,
    /// Identifier paths only. Never include the source of arbitrary arguments.
    pub bindings: Map<String, Vec<String>>,
}

impl Scope {
    fn decide(
        &mut self,
        verdict: &'static str,
        operation: &'static str,
        target: &'static str,
        reason: &'static str,
    ) {
        self.verdict = verdict;
        self.operation = operation;
        self.target = target;
        self.reason = reason;
    }
}

// A role name is only an attribution hint. It cannot establish authorization
// or make an exception reasonable. A literal may also name a human.
fn role(flow: &Flow) -> Option<usize> {
    flow.params.iter().position(|p| {
        matches!(
            p.as_deref(),
            Some("actor" | "principal" | "operator" | "actor_id" | "user_id")
        )
    })
}

fn origin(caller: &Flow, call: &Site, slot: usize) -> &'static str {
    if call.literal_args.contains(&slot) {
        return "fixed";
    }
    if let Some(Some(arg)) = call.args.get(slot)
        && !caller.shadowed.contains(arg)
        && caller.params.iter().flatten().any(|p| p == arg)
    {
        return "parameter";
    }
    "unknown"
}

fn actor_sources(
    arch: &Architecture,
    graph: &Graph<'_>,
    target: &str,
    obs: &mut Observation,
    scope: &mut Scope,
) {
    let flow = &graph[target].flow;
    let Some(index) = role(flow) else { return };
    scope.actor = "parameter";
    for (key, path) in &arch.paths {
        let [step] = path.steps.as_slice() else {
            continue;
        };
        if step.target != target {
            continue;
        }
        let caller = &graph[&path.entry].flow;
        if let Some(site) = caller
            .sites
            .iter()
            .find(|s| (s.line, s.col) == (step.line, step.col) && s.args.len() == flow.params.len())
        {
            obs.via.insert(key.clone());
            scope
                .actor_paths
                .insert(key.clone(), origin(caller, site, index));
        }
    }
    if !flow.public && !scope.actor_paths.is_empty() {
        let sources: Set<_> = scope.actor_paths.values().copied().collect();
        scope.actor = if sources.len() > 1 {
            "mixed"
        } else {
            sources.first().copied().unwrap()
        };
    }
}

fn site<'a>(func: &'a Function<'_>, f: &Fact) -> Option<&'a Site> {
    func.flow.sites.iter().find(|s| s.sql_start == Some(pos(f)))
}

fn parsed(f: &Fact) -> Option<Update> {
    sql::update(f.detail.split_once(' ')?.1)
}

fn bindings(u: &Update, call: &Site) -> Map<String, Vec<String>> {
    u.bindings
        .iter()
        .filter_map(|(col, indexes)| {
            let paths = indexes
                .iter()
                .map(|i| call.sql_values.get(*i)?.clone())
                .collect::<Option<Vec<_>>>()?;
            Some((col.clone(), paths))
        })
        .collect()
}

fn branch_result(func: &Function<'_>, f: &Fact) -> Option<(Position, Option<Position>)> {
    let check = func.flow.row_checks.iter().find(|c| c.write == pos(f))?;
    Some((check.branch_end?, check.direct_call))
}

#[derive(PartialEq)]
enum Companion {
    Direct,
    Unresolved,
    Missing,
}

// Only associate a companion reached inside this UPDATE's success branch,
// passed the same handle, and actually writing through that parameter.
fn companion(
    arch: &Architecture,
    graph: &Graph<'_>,
    symbol: &str,
    f: &Fact,
    obs: &mut Observation,
    scope: &mut Scope,
) -> Companion {
    let func = &graph[symbol];
    let Some((end, direct)) = branch_result(func, f) else {
        return Companion::Missing;
    };
    let Some((handle, _)) = f.detail.split_once(' ') else {
        return Companion::Missing;
    };
    if handle == "_" || func.flow.shadowed.contains(handle) {
        return Companion::Missing;
    }
    let begin = func
        .facts
        .iter()
        .rev()
        .find(|item| item.kind == "begin" && item.detail == handle && pos(item) < pos(f));
    let commit = func
        .facts
        .iter()
        .find(|item| item.kind == "commit" && item.detail == handle && pos(item) > pos(f));
    let (Some(begin), Some(commit)) = (begin, commit) else {
        return Companion::Missing;
    };
    if pos(commit) < end {
        return Companion::Missing;
    }
    let mut result = Companion::Missing;
    for edge in &func.edges {
        let call = &func.flow.sites[edge.site];
        let at = (call.line, call.col);
        if at <= pos(f) || at >= end {
            continue;
        }
        let dest = &graph[&edge.target];
        if call.args.len() != dest.flow.params.len() {
            continue;
        }
        let Some(write) = dest.facts.iter().find(|fact| {
            fact.kind == "write"
                && !fact.nested
                && fact.detail.split_once(' ').is_some_and(|(receiver, sql)| {
                    sql.to_ascii_lowercase().starts_with("insert ")
                        && !dest.flow.shadowed.contains(receiver)
                        && call.args.iter().zip(&dest.flow.params).any(|(a, p)| {
                            a.as_deref() == Some(handle) && p.as_deref() == Some(receiver)
                        })
                })
        }) else {
            continue;
        };
        // The companion must insert a binding passed from the row filter,
        // not just write some unrelated record using the same transaction.
        let Some(insert) = site(dest, write) else {
            continue;
        };
        let same_row = call.args.iter().zip(&dest.flow.params).any(|(arg, param)| {
            let (Some(arg), Some(param)) = (arg, param) else {
                return false;
            };
            !dest.flow.shadowed.contains(param)
                && scope.bindings.iter().any(|(col, values)| {
                    scope.filters[col] == "parameter" && values.as_slice() == [arg.as_str()]
                })
                && insert.sql_values.iter().flatten().any(|v| v == param)
        });
        if !same_row {
            continue;
        }
        let Some((key, _)) = arch.paths.iter().find(|(_, p)| {
            let [step] = p.steps.as_slice() else {
                return false;
            };
            p.entry == symbol && step.target == edge.target && (step.line, step.col) == at
        }) else {
            continue;
        };
        obs.via.insert(key.clone());
        obs.related
            .extend([write.id.clone(), begin.id.clone(), commit.id.clone()]);
        if direct != Some(at) {
            result = Companion::Unresolved;
            continue;
        }
        if let Some(idx) = role(&dest.flow) {
            let source = origin(&func.flow, call, idx);
            if source != "parameter" || scope.actor == "unknown" {
                scope.actor = source
            }
        }
        return Companion::Direct;
    }
    result
}

fn related_target(
    func: &Function<'_>,
    scope: &Scope,
    field: &str,
    supports: &[Observation],
    facts: &Map<&str, &Fact>,
    arch: &Architecture,
    obs: &mut Observation,
) -> Option<String> {
    let f = facts[obs.fact.as_str()];
    // Require a checked primary write to a distinct binding on the same
    // handle, an equality branch on its result and a direct projection
    // from the very receiver of that check.
    let (handle, _) = f.detail.split_once(' ')?;
    if handle == "_" || func.flow.shadowed.contains(handle) {
        return None;
    }
    for support in supports.iter().filter(|s| s.path == obs.path) {
        let primary = facts[support.fact.as_str()];
        if primary.nested || pos(primary) <= pos(f) || primary.detail.split_once(' ')?.0 != handle {
            continue;
        }
        let cmd = site(func, primary)?;
        let u = parsed(primary)?;
        let Assignment::Slot(slot) = u.fields.get(field)? else {
            continue;
        };
        let args = cmd.sql_args.get(*slot)?;
        let gate = support
            .via
            .iter()
            .find_map(|path| arch.paths[path].steps.first())?;
        let call = func
            .flow
            .sites
            .iter()
            .find(|s| (s.line, s.col) == (gate.line, gate.col))?;
        let (Some(result), Some(receiver)) = (&call.result, &call.receiver) else {
            continue;
        };
        if (call.line, call.col) >= pos(f)
            || !args.contains(result)
            || func.flow.shadowed.contains(receiver)
        {
            continue;
        }
        let Some([branch, projection]) = f.conditions.last_chunk::<2>() else {
            continue;
        };
        let test = branch.split_whitespace().collect::<String>();
        let Some(value) = test.strip_prefix(&format!("if{result}==")) else {
            continue;
        };
        if value.is_empty()
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':'))
        {
            continue;
        }
        let projected = projection.split_whitespace().collect::<String>();
        let Some((name, member)) = projected
            .strip_prefix("ifletSome(")?
            .split_once(&format!(")={receiver}."))
        else {
            continue;
        };
        if func.flow.shadowed.contains(name)
            || member.is_empty()
            || member.contains('.')
            || !member
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            continue;
        }
        let targets = bindings(&u, cmd);
        for (col, other) in &scope.bindings {
            let Some([current]) = targets.get(col).map(Vec::as_slice) else {
                continue;
            };
            if scope.filters[col] != "parameter"
                || u.filters[col] != "parameter"
                || member == col
                || other.len() != 1
                || other[0] != name
                || current == name
                || func.flow.shadowed.contains(current)
                || !func.flow.params.iter().flatten().any(|p| p == current)
            {
                continue;
            }
            let paired = func.facts.iter().find(|other| {
                other.kind == "write"
                    && pos(other) > pos(f)
                    && pos(other) < pos(primary)
                    && other.conditions == f.conditions
                    && other.detail.split_once(' ').is_some_and(|(h, sql)| {
                        h == handle && sql.to_ascii_lowercase().starts_with("insert ")
                    })
                    && site(func, other)
                        .is_some_and(|insert| insert.sql_values.iter().flatten().any(|v| v == name))
            });
            let Some(paired) = paired else { continue };
            obs.related.extend([primary.id.clone(), paired.id.clone()]);
            obs.via.extend(support.via.clone());
            return Some(format!("{receiver}.{member}"));
        }
    }
    None
}

// Infer a recovery only when the SQL itself restricts the old state,
// advances a counter and rechecks an upper bound against a clock input.
fn clock_bound(u: &Update, scope: &Scope, flow: &Flow) -> bool {
    u.non_null.iter().any(|col| {
        let Some([bound]) = scope.bindings.get(col).map(Vec::as_slice) else {
            return false;
        };
        u.filters.get(col).is_some_and(|k| k == "upper_bound")
            && matches!(
                bound.as_str(),
                "now" | "timestamp" | "as_of" | "cutoff" | "today"
            )
            && flow.params.iter().flatten().any(|p| p == bound)
            && !flow.shadowed.contains(bound)
    })
}

// Require a matching single-record transition before calling a wider
// write a bulk operation. Preserve partition conditions and their bindings.
fn same_transition(
    writer: &Function<'_>,
    primary: &Fact,
    field: &str,
    u: &Update,
    scope: &Scope,
) -> bool {
    let (Some(one), Some(stmt)) = (parsed(primary), site(writer, primary)) else {
        return false;
    };
    let single = bindings(&one, stmt);
    !one.opaque
        && one.ambiguous.is_empty()
        && one.literals == u.literals
        && one.values == u.values
        && one.fields == u.fields
        && single
            .get(field)
            .is_some_and(|ids| ids.len() == 1 && !ids[0].starts_with("self."))
        && scope
            .filters
            .iter()
            .filter(|(_, k)| k.as_str() == "parameter")
            .all(|(col, _)| {
                scope.bindings.contains_key(col) && scope.bindings.get(col) == single.get(col)
            })
        && one
            .filters
            .iter()
            .all(|(col, k)| col == field || scope.filters.get(col) == Some(k))
}

pub(super) fn classify(
    arch: &Architecture,
    graph: &Graph<'_>,
    facts: &Map<&str, &Fact>,
    rules: &mut [Invariant],
) {
    let mut pairs = Map::new();
    for r in rules.iter().filter(|r| r.kind == "guard_predicate") {
        if let Some((check, col)) = r.constraint.split_once(':') {
            pairs.insert((r.tables.clone(), check.to_owned()), col.to_owned());
        }
    }
    for rule in rules {
        let (field, pattern) = rule
            .constraint
            .split_once(':')
            .unwrap_or((&rule.constraint, ""));
        for obs in &mut rule.exceptions {
            let symbol = arch.paths[&obs.path].target();
            let func = &graph[symbol];
            let f = facts[obs.fact.as_str()];
            let mut scope = Scope {
                verdict: "needs_review",
                operation: "unresolved",
                target: "unknown",
                reason: "insufficient_evidence",
                actor: "unknown",
                projection: None,
                actor_paths: Map::new(),
                assignments: Set::new(),
                filters: Map::new(),
                bindings: Map::new(),
            };
            actor_sources(arch, graph, symbol, obs, &mut scope);
            let Some(u) = parsed(f) else {
                obs.applicability = Some(scope);
                continue;
            };
            scope.assignments = u.fields.keys().cloned().collect();
            scope.filters = u.filters.clone();
            let call = site(func, f);
            if let Some(call) = call {
                scope.bindings = bindings(&u, call);
            }
            scope.operation = "update";
            if u.opaque || !u.ambiguous.is_empty() {
                if obs.reason == "row_count_discarded" {
                    scope.decide("possible_bypass", "update", "unknown", "discarded_result");
                }
                obs.applicability = Some(scope);
                continue;
            }
            let bound = clock_bound(&u, &scope, &func.flow);
            let state_change = u.literals.keys().any(|col| u.values.contains_key(col));
            let counter = |field: &str| u.fields.get(field) == Some(&Assignment::Increment);
            let version_policy = match rule.kind {
                "predicate" => pattern == "parameter" && counter(field),
                "guard" => pairs
                    .get(&(rule.tables.clone(), field.into()))
                    .is_some_and(|c| counter(c)),
                "affected_rows" => {
                    obs.reason == "success_branch_only" && u.fields.keys().any(|c| counter(c))
                }
                _ => false,
            };
            let pair = if version_policy && state_change {
                companion(arch, graph, symbol, f, obs, &mut scope)
            } else {
                Companion::Missing
            };
            let loop_key = call.and_then(|c| c.iterator.as_ref()).is_some_and(|x| {
                scope
                    .bindings
                    .values()
                    .any(|v| v.as_slice() == [x.as_str()])
            });
            let fixed_set = scope.bindings.get(field).is_some_and(|v| v.len() > 1);
            let limited =
                rule.kind == "predicate" && pattern == "parameter" && !u.fields.contains_key(field);
            let constrained = u.filters.values().any(|k| k == "parameter");
            if pair == Companion::Unresolved {
                scope.decide(
                    "needs_review",
                    "recovery_candidate",
                    "filtered_row",
                    "companion_execution_unresolved",
                );
            } else if pair == Companion::Direct && bound && constrained {
                scope.decide(
                    "likely_exception",
                    "guarded_recovery",
                    "filtered_row",
                    "clock_rechecked_and_conditional_companion",
                );
            } else if pair == Companion::Direct && loop_key {
                scope.decide(
                    "needs_review",
                    "recovery_candidate",
                    "loop_item",
                    "conditional_companion_without_clock_recheck",
                );
            } else if limited
                && fixed_set
                && u.fields
                    .keys()
                    .all(|col| u.filters.get(col).is_some_and(|k| k == "is_null"))
            {
                scope.decide(
                    "likely_exception",
                    "fill_missing",
                    "explicit_set",
                    "bounded_keys_and_null_fields",
                );
            } else if limited
                && !u.filters.contains_key(field)
                && bound
                && state_change
                && constrained
                && u.fields.len() == 1
                && branch_result(func, f).is_none()
                && let Some(single) = rule.supports.iter().find(|w| {
                    let primary = facts[w.fact.as_str()];
                    let writer = &graph[arch.paths[&w.path].target()];
                    same_transition(writer, primary, field, &u, &scope)
                })
            {
                obs.related.insert(single.fact.clone());
                obs.via.insert(single.path.clone());
                scope.decide(
                    "likely_exception",
                    "bulk_expiry",
                    "filtered_set",
                    "clock_and_state_constrained",
                );
            } else if rule.kind == "transition"
                && let Some(source) =
                    related_target(func, &scope, field, &rule.supports, facts, arch, obs)
            {
                scope.projection = Some(source);
                scope.decide(
                    "likely_exception",
                    "companion_update",
                    "related_record",
                    "checked_result_and_related_binding",
                );
            } else if rule.kind == "predicate"
                && pattern == "value"
                && !u.fields.contains_key(field)
            {
                scope.decide(
                    "needs_review",
                    "other_fields",
                    "filtered_row",
                    "filtered_field_unchanged",
                );
            } else if rule.kind == "transition"
                || rule.kind == "increment"
                || (rule.kind == "predicate" && (counter(field) || u.fields.contains_key(field)))
                || obs.reason == "row_count_discarded"
                || obs.reason == "companion_not_seen"
                || obs.reason == "check_not_seen"
            {
                scope.decide(
                    "possible_bypass",
                    "update",
                    "unknown",
                    "no_alternative_enforcement_seen",
                );
            }
            obs.applicability = Some(scope);
        }
    }
}
