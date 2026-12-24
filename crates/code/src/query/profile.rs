//! Snapshot index profiles, structural edge extraction, and NDJSON record helpers.

use crate::{profile::IndexProfile, provenance::Provenance};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) struct Declaration<'a> {
    pub(super) path: &'a str,
    pub(super) qualified: &'a str,
    pub(super) name: &'a str,
    pub(super) id: &'a str,
    pub(super) start: u64,
    pub(super) end: u64,
}
pub(super) struct StructuralEdge<'a> {
    pub(super) kind: &'static str,
    pub(super) from: &'a str,
    pub(super) to: &'a str,
    pub(super) line: u64,
}
impl StructuralEdge<'_> {
    pub(super) fn record(&self, fast: bool) -> serde_json::Value {
        let mut record = serde_json::json!({
            "record_type": "relation", "type": self.kind,
            "from_id": if self.kind == "DEFINES" {format!("file:{}", self.from)} else {self.from.to_owned()},
            "to_id": self.to, "line": self.line, "resolution": "exact", "confidence": 1.0,
        });
        if !fast {
            record["provenance"] = serde_json::json!(Provenance::Extracted);
        }
        record
    }
}

/// Both snapshot views use the same file and qualified-name ownership rules.
pub(super) fn structure<'a>(
    symbols: impl Iterator<Item = Declaration<'a>> + Clone,
) -> Vec<StructuralEdge<'a>> {
    let mut owners = BTreeMap::new();
    for s in symbols.clone() {
        owners
            .entry((s.path, s.qualified))
            .or_insert_with(Vec::new)
            .push(s);
    }
    let mut relations = Vec::new();
    for Declaration {
        path,
        qualified,
        name,
        start,
        end,
        id,
    } in symbols
    {
        let mut emit = |kind, from| {
            relations.push(StructuralEdge {
                kind,
                from,
                to: id,
                line: start,
            })
        };
        emit("DEFINES", path);
        // Strip the actual symbol name. Quoted names and some qualified names
        // can themselves include a namespace separator.
        let Some(owner) = qualified
            .strip_suffix(name)
            .and_then(|prefix| prefix.strip_suffix("::"))
            .or_else(|| {
                let family = crate::lang::Family::of(Path::new(path))?;
                match family {
                    crate::lang::Family::Julia => {
                        crate::lang::julia::structural_owner(qualified, name)
                    }
                    _ => crate::lang::beam::structural_owner(family, qualified, name),
                }
            })
        else {
            continue;
        };
        let Some(candidates) = owners.get(&(path, owner)) else {
            continue;
        };
        // Repeated declarations can share a qualified name. Attach only to a
        // unique enclosing declaration or a unique detached owner.
        let mut enclosing = candidates
            .iter()
            .filter(|candidate| candidate.start <= start && candidate.end >= end);
        let parent = match (enclosing.next(), enclosing.next(), candidates.as_slice()) {
            (Some(parent), None, _) => Some(*parent),
            (None, None, [parent]) => Some(*parent),
            _ => None,
        };
        if let Some(parent) = parent {
            emit("CONTAINS", parent.id);
        }
    }
    relations
}

pub(super) fn record_structure(records: &[serde_json::Value]) -> Vec<StructuralEdge<'_>> {
    structure(
        records
            .iter()
            .filter(|r| r["record_type"] == "symbol")
            .map(|r| Declaration {
                path: r["path"].as_str().unwrap(),
                qualified: r["qualified"].as_str().unwrap(),
                name: r["name"].as_str().unwrap(),
                id: r["id"].as_str().unwrap(),
                start: r["start"].as_u64().unwrap(),
                end: r["end"].as_u64().unwrap(),
            }),
    )
}

pub(super) fn apply_profile(
    mut records: Vec<serde_json::Value>,
    profile: IndexProfile,
) -> Vec<serde_json::Value> {
    let structural = record_structure(&records)
        .iter()
        .map(|e| e.record(false))
        .collect::<Vec<_>>();
    // Keep the summary as the last record.
    let summary = records.pop();
    records.extend(structural);
    records.extend(summary);
    let allowed = profile.relation_set();
    let mut values = Vec::new();
    let mut relation_counts = serde_json::Map::new();
    let mut referenced_external = BTreeSet::new();
    for mut record in records {
        match record.get("record_type").and_then(|value| value.as_str()) {
            Some("relation") => {
                let Some(kind) = record.get("type").and_then(|value| value.as_str()) else {
                    continue;
                };
                if !allowed.contains(&kind) {
                    continue;
                }
                if let Some(target) = record.get("to_id").and_then(|value| value.as_str())
                    && target.starts_with("external:")
                {
                    referenced_external.insert(target.to_owned());
                }
                count_relation(&mut relation_counts, kind);
                if profile == IndexProfile::Fast
                    && let Some(object) = record.as_object_mut()
                {
                    object.remove("provenance");
                }
                values.push(record);
            }
            Some("unresolved_call") if profile != IndexProfile::Full => {}
            Some("header") | Some("summary") => values.push(record),
            Some("external") => {
                values.push(record);
            }
            _ => values.push(record),
        }
    }
    values.retain(|value| {
        value.get("record_type").and_then(|item| item.as_str()) != Some("external")
            || value
                .get("id")
                .and_then(|item| item.as_str())
                .is_some_and(|id| referenced_external.contains(id))
    });
    for value in &mut values {
        if value["record_type"] == "header" || value["record_type"] == "summary" {
            profile_metadata(value, profile, &relation_counts);
        }
    }
    values
}

pub(super) fn count_relation(
    counts: &mut serde_json::Map<String, serde_json::Value>,
    kind: &str,
) {
    let next = counts.get(kind).and_then(|n| n.as_u64()).unwrap_or(0) + 1;
    counts.insert(kind.to_owned(), serde_json::json!(next));
}

pub(super) fn profile_metadata(
    value: &mut serde_json::Value,
    profile: IndexProfile,
    relation_counts: &serde_json::Map<String, serde_json::Value>,
) {
    let allowed = profile.relation_set();
    let relation_set = allowed
        .iter()
        .map(|kind| serde_json::Value::String((*kind).into()))
        .collect::<Vec<_>>();
    let skipped = profile
        .skipped_relation_families()
        .into_iter()
        .map(serde_json::Value::String)
        .collect::<Vec<_>>();
    value["profile"] = serde_json::json!(profile.as_str());
    value["profile_limits"] = profile_limits(profile);
    value["relation_set"] = serde_json::Value::Array(relation_set);
    value["skipped_relation_families"] = serde_json::Value::Array(skipped);
    if let Some(features) = value.get_mut("schema_features")
        && let Some(items) = features.as_array_mut()
        && !items.iter().any(|item| item == "index_profile")
    {
        items.push(serde_json::json!("index_profile"));
    }
    if value["record_type"] == "header" {
        value["relation_counts"] = serde_json::Value::Object(relation_counts.clone());
        if profile == IndexProfile::SyntaxOnly {
            for key in [
                "calls_total",
                "calls_resolved",
                "calls_unresolved",
                "internal_calls_total",
                "internal_calls_resolved",
                "external_calls_total",
                "external_calls_resolved",
            ] {
                value[key] = serde_json::json!(0);
            }
            value["resolution_rate"] = serde_json::json!(1.0);
            value["internal_resolution_rate"] = serde_json::json!(1.0);
            value["external_resolution_rate"] = serde_json::json!(1.0);
        }
    } else {
        value["relations"] = serde_json::Value::Object(relation_counts.clone());
    }
}

pub(super) fn write_snapshot_record(output: &mut impl Write, record: &serde_json::Value) -> Result<()> {
    serde_json::to_writer(&mut *output, record)?;
    output.write_all(b"\n")?;
    Ok(())
}

pub(super) fn append_ndjson_line(output: &mut String, record: &serde_json::Value) {
    use std::fmt::Write;
    writeln!(output, "{record}").expect("writing to a String");
}

pub(super) fn snapshot_ndjson(values: impl IntoIterator<Item = serde_json::Value>) -> String {
    let mut snapshot = String::new();
    for record in values {
        append_ndjson_line(&mut snapshot, &record);
    }
    snapshot
}

pub(super) fn profile_limits(profile: IndexProfile) -> serde_json::Value {
    match profile {
        IndexProfile::Full => serde_json::json!({
            "evidence": "full",
            "call_resolution": "full",
        }),
        IndexProfile::Fast => serde_json::json!({
            "evidence": "omitted",
            "call_resolution": "shallow",
            "call_coverage": "unmeasured",
        }),
        IndexProfile::SyntaxOnly => serde_json::json!({
            "evidence": "none",
            "call_resolution": "none",
        }),
    }
}

pub(super) fn filter_snapshot_records(
    records: Vec<serde_json::Value>,
    mut keep: impl FnMut(&serde_json::Value) -> bool,
) -> String {
    snapshot_ndjson(records.into_iter().filter(|record| keep(record)))
}

pub(super) fn match_edge_record(
    record: &serde_json::Value,
    from: Option<&str>,
    to: Option<&str>,
    relation: Option<&str>,
) -> bool {
    record["record_type"] == "relation"
        && relation.is_none_or(|want| record["type"].as_str() == Some(want))
        && from.is_none_or(|want| record["from_id"].as_str() == Some(want))
        && to.is_none_or(|want| record["to_id"].as_str() == Some(want))
}

