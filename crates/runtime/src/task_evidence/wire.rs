//! The v2 wire factors out repeated working-tree paths. It retains every
//! v1 span's content digest, line coordinates, rank and authorization handle.
use super::{Anchor, Candidate, ContextEnvelope, Coverage, EvidenceFormat, EvidenceSource, review};
use serde::{Serialize, Serializer};
use std::borrow::Cow;
use std::collections::HashMap;

#[derive(Serialize)]
struct Envelope<'a, E> {
    schema: &'static str,
    workspace: &'a str,
    head: Option<&'a str>,
    intent: &'a str,
    untrusted: bool,
    limit_bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_tokens: Option<usize>,
    used_bytes: usize,
    providers: &'a [Coverage],
    #[serde(skip_serializing_if = "<[String]>::is_empty")]
    conflicts: &'a [String],
    #[serde(skip_serializing_if = "skip_code_sources")]
    code_sources: Option<&'a [CodeSource<'a>]>,
    evidence: E,
    #[serde(skip_serializing_if = "Option::is_none")]
    review: Option<&'a review::ReviewScope>,
}

fn skip_code_sources(sources: &Option<&[CodeSource<'_>]>) -> bool {
    sources.is_none_or(|sources| sources.is_empty())
}

impl ContextEnvelope {
    fn as_wire<'a, E>(
        &'a self,
        schema: &'static str,
        providers: &'a [Coverage],
        code_sources: Option<&'a [CodeSource<'a>]>,
        evidence: E,
    ) -> Envelope<'a, E> {
        Envelope {
            schema,
            workspace: &self.workspace,
            head: self.head.as_deref(),
            intent: &self.intent,
            untrusted: self.untrusted,
            limit_bytes: self.limit_bytes,
            limit_tokens: self.limit_tokens,
            used_bytes: self.used_bytes,
            providers,
            conflicts: &self.conflicts,
            code_sources,
            evidence,
            review: self.review.as_ref(),
        }
    }

    fn wire_providers(&self) -> Cow<'_, [Coverage]> {
        let Some(head) = self.head.as_deref() else {
            return Cow::Borrowed(&self.providers);
        };
        if self
            .providers
            .iter()
            .all(|coverage| coverage.revision.as_deref() != Some(head))
        {
            return Cow::Borrowed(&self.providers);
        }
        let mut providers = self.providers.clone();
        for coverage in &mut providers {
            if coverage.revision.as_deref() == Some(head) {
                coverage.revision = None;
            }
        }
        Cow::Owned(providers)
    }
}

impl Serialize for ContextEnvelope {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.format {
            EvidenceFormat::ExpandedProbe => {
                let providers = self.wire_providers();
                self.as_wire("memora.task-evidence/v1", &providers, None, &self.evidence)
                    .serialize(serializer)
            }
            EvidenceFormat::Compact | EvidenceFormat::CompactLocations => {
                let compact = Compact::from(
                    &self.evidence,
                    self.head.as_deref(),
                    matches!(self.format, EvidenceFormat::CompactLocations),
                );
                let providers = self.wire_providers();
                self.as_wire(
                    "memora.task-evidence/v2",
                    &providers,
                    Some(&compact.code_sources),
                    &compact.evidence,
                )
                .serialize(serializer)
            }
        }
    }
}

#[derive(Serialize)]
struct CodeSource<'a> {
    path: &'a str,
    kind: &'a str,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Item<'a> {
    Code {
        file: usize,
        lines: [usize; 2],
        digest: &'a str,
        rank: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        excerpt: Option<&'a str>,
        handle: &'a str,
    },
    Full(Box<Cow<'a, Candidate>>),
}

#[derive(Default, Serialize)]
struct Compact<'a> {
    code_sources: Vec<CodeSource<'a>>,
    evidence: Vec<Item<'a>>,
}

impl<'a> Compact<'a> {
    fn from(items: &'a [Candidate], head: Option<&str>, locations_only: bool) -> Self {
        let mut wire = Self::default();
        let mut known = HashMap::new();
        for candidate in items {
            let r = &candidate.reference;
            if r.provider == EvidenceSource::Code
                && candidate.provenance == "working_tree"
                && r.revision == head.unwrap_or("unborn")
                && let Anchor::Lines { start, end } = r.anchor
                && let (Some(digest), Some(handle), Some(excerpt)) = (
                    r.digest.as_deref(),
                    candidate.handle.as_deref(),
                    candidate.excerpt.as_str(),
                )
            {
                let path = r.record.as_str();
                let kind = candidate.kind.as_str();
                let file = *known.entry((path, kind)).or_insert_with(|| {
                    let index = wire.code_sources.len();
                    wire.code_sources.push(CodeSource { path, kind });
                    index
                });
                wire.evidence.push(Item::Code {
                    file,
                    lines: [start, end],
                    digest,
                    rank: candidate.rank,
                    excerpt: (!locations_only).then_some(excerpt),
                    handle,
                });
            } else if locations_only {
                wire.evidence
                    .push(Item::Full(Box::new(Cow::Owned(locations_only_candidate(
                        candidate,
                    )))));
            } else {
                wire.evidence
                    .push(Item::Full(Box::new(Cow::Borrowed(candidate))));
            }
        }
        wire
    }
}

fn locations_only_candidate(candidate: &Candidate) -> Candidate {
    let mut projected = candidate.clone();
    match &mut projected.excerpt {
        serde_json::Value::String(_) => projected.excerpt = serde_json::Value::Null,
        serde_json::Value::Object(map) => {
            map.remove("text");
        }
        _ => {}
    }
    projected
}

pub(super) fn source_fragment(
    items: &[Candidate],
    format: EvidenceFormat,
    head: Option<&str>,
) -> serde_json::Result<String> {
    match format {
        EvidenceFormat::ExpandedProbe => serde_json::to_string(items),
        EvidenceFormat::Compact | EvidenceFormat::CompactLocations => {
            serde_json::to_string(&Compact::from(
                items,
                head,
                matches!(format, EvidenceFormat::CompactLocations),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::task_evidence::{EvidenceRef, ProviderState, digest};
    use memora_code::token_count;
    use serde_json::{json, to_string, to_value};

    #[test]
    fn compact_file_table_keeps_disjoint_ranges_and_digests() {
        let revision = "5fced6b5e95800fe582970c4bdd8cc296d393746";
        let input = |line, text: &str| Candidate {
            reference: EvidenceRef {
                provider: EvidenceSource::Code,
                record: "src/缴费.rs".into(),
                revision: revision.into(),
                digest: Some(digest(text)),
                anchor: Anchor::Lines {
                    start: line,
                    end: line,
                },
            },
            kind: "code".into(),
            provenance: "working_tree",
            rank: line,
            excerpt: json!(text),
            handle: Some(format!("r{line:032}")),
        };
        let mut graph = input(65, "pub fn settled() -> bool { true }");
        graph.kind = "changed_symbol".into();
        graph.provenance = "git";
        graph.handle = None;
        let evidence = vec![
            input(3, "use std::time::Duration;"),
            graph,
            input(52, "pub fn duration() -> Duration { Duration::ZERO }"),
        ];
        let mut envelope = ContextEnvelope {
            format: EvidenceFormat::ExpandedProbe,
            workspace: "pay".into(),
            head: Some(revision.into()),
            intent: "what".into(),
            untrusted: true,
            limit_bytes: 4096,
            limit_tokens: Some(2048),
            used_bytes: 0,
            providers: vec![],
            evidence,
            review: None,
            protected_pairs: 0,
            conflicts: vec![],
        };
        let full = to_value(&envelope).unwrap();
        let full_tokens = token_count(&to_string(&envelope).unwrap());
        envelope.format = EvidenceFormat::Compact;
        let compact = to_value(&envelope).unwrap();
        assert_eq!(compact["schema"], "memora.task-evidence/v2");
        assert_eq!(
            compact["code_sources"],
            json!([{"path":"src/缴费.rs","kind":"code"}])
        );
        assert_eq!(compact["evidence"][1], full["evidence"][1]);
        for i in [0, 2] {
            let v1 = &full["evidence"][i];
            let v2 = &compact["evidence"][i];
            let source = &compact["code_sources"][v2["file"].as_u64().unwrap() as usize];
            assert_eq!(source["path"], v1["ref"]["record"]);
            assert_eq!(source["kind"], v1["kind"]);
            assert_eq!(compact["head"], v1["ref"]["revision"]);
            assert_eq!(v2["digest"], v1["ref"]["digest"]);
            assert_eq!(
                v2["lines"],
                json!([v1["ref"]["anchor"]["start"], v1["ref"]["anchor"]["end"]])
            );
            for key in ["rank", "excerpt", "handle"] {
                assert_eq!(v2[key], v1[key]);
            }
        }
        assert!(token_count(&to_string(&envelope).unwrap()) < full_tokens);
    }

    #[test]
    fn provider_coverage_exposes_lifecycle_grounding_and_verification() {
        let envelope = ContextEnvelope {
            format: EvidenceFormat::CompactLocations,
            workspace: "pay".into(),
            head: Some("head".into()),
            intent: "should".into(),
            untrusted: true,
            limit_bytes: 4096,
            limit_tokens: None,
            used_bytes: 0,
            providers: vec![
                Coverage {
                    source: EvidenceSource::Code,
                    state: ProviderState::Available,
                    lifecycle: "current",
                    grounding: "observed",
                    verification_required: true,
                    candidates: 1,
                    selected: 1,
                    deduplicated: 0,
                    budget_omitted: 0,
                    ranked_unmaterialized_lines: 0,
                    filtered_unverifiable: 0,
                    revision: Some("head".into()),
                },
                Coverage {
                    source: EvidenceSource::ApprovedMemory,
                    state: ProviderState::Available,
                    lifecycle: "current",
                    grounding: "approved",
                    verification_required: false,
                    candidates: 1,
                    selected: 1,
                    deduplicated: 0,
                    budget_omitted: 0,
                    ranked_unmaterialized_lines: 0,
                    filtered_unverifiable: 0,
                    revision: None,
                },
            ],
            evidence: vec![],
            review: None,
            protected_pairs: 0,
            conflicts: vec![],
        };
        let value = to_value(&envelope).unwrap();
        assert_eq!(
            value["providers"][0],
            json!({
                "source": "code",
                "state": "available",
                "lifecycle": "current",
                "grounding": "observed",
                "verification_required": true,
                "candidates": 1,
                "selected": 1,
                "deduplicated": 0,
                "budget_omitted": 0
            })
        );
        assert_eq!(value["providers"][1]["grounding"], "approved");
        assert_eq!(value["providers"][1]["verification_required"], false);
    }

    #[test]
    fn locations_only_strips_inline_source_from_git_and_domain_candidates() {
        let revision = "5fced6b5e95800fe582970c4bdd8cc296d393746";
        let changed = Candidate {
            reference: EvidenceRef {
                provider: EvidenceSource::Code,
                record: "src/lib.rs".into(),
                revision: revision.into(),
                digest: Some(digest("fn settled() {}")),
                anchor: Anchor::Lines { start: 1, end: 1 },
            },
            kind: "changed_symbol".into(),
            provenance: "git",
            rank: 1,
            excerpt: json!({"text":"fn settled() {}","symbol":"settled"}),
            handle: None,
        };
        let linked = Candidate {
            reference: EvidenceRef {
                provider: EvidenceSource::Code,
                record: "src/pay.rs".into(),
                revision: revision.into(),
                digest: Some(digest("fn pay() {}")),
                anchor: Anchor::Lines { start: 4, end: 6 },
            },
            kind: "domain_linked_code".into(),
            provenance: "git",
            rank: 2,
            excerpt: json!({"text":"fn pay() {}","symbol":"pay"}),
            handle: None,
        };
        let envelope = ContextEnvelope {
            format: EvidenceFormat::CompactLocations,
            workspace: "pay".into(),
            head: Some(revision.into()),
            intent: "review".into(),
            untrusted: true,
            limit_bytes: 4096,
            limit_tokens: None,
            used_bytes: 0,
            providers: vec![],
            evidence: vec![changed, linked],
            review: None,
            protected_pairs: 0,
            conflicts: vec![],
        };
        let value = to_value(&envelope).unwrap();
        for item in value["evidence"].as_array().unwrap() {
            assert!(item["excerpt"]["text"].is_null(), "{item}");
            assert!(item["ref"]["digest"].is_string(), "{item}");
        }
        assert_eq!(value["evidence"][0]["excerpt"]["symbol"], "settled");
    }

    #[test]
    fn empty_four_provider_envelope_fits_the_minimum_budget() {
        let providers = [
            EvidenceSource::Code,
            EvidenceSource::History,
            EvidenceSource::Knowledge,
            EvidenceSource::ApprovedMemory,
        ]
        .into_iter()
        .map(|source| Coverage {
            source,
            state: ProviderState::NoMatch,
            lifecycle: "current",
            grounding: "observed",
            verification_required: true,
            candidates: 0,
            selected: 0,
            deduplicated: 0,
            budget_omitted: 0,
            ranked_unmaterialized_lines: 0,
            filtered_unverifiable: 0,
            revision: Some("a".repeat(40)),
        })
        .collect();
        let mut envelope = ContextEnvelope {
            format: EvidenceFormat::Compact,
            workspace: "pay".into(),
            head: Some("a".repeat(40)),
            intent: "what".into(),
            untrusted: true,
            limit_bytes: 1024,
            limit_tokens: None,
            used_bytes: 0,
            providers,
            evidence: vec![],
            review: None,
            protected_pairs: 0,
            conflicts: vec![],
        };
        let wire = to_string(&envelope).unwrap();
        envelope.used_bytes = wire.len();
        let measured = to_string(&envelope).unwrap();
        assert!(
            measured.len() <= 1024,
            "empty envelope is {} bytes",
            measured.len()
        );
    }
}
