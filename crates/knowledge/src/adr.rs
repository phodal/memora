//! Recognize lifecycle metadata in Markdown architecture decision records.
use crate::{Node, extract::read_project_file};
use std::path::{Component, Path};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Status {
    Unspecified,
    Accepted,
    Implemented,
    Pending,
    Amended,
    Inactive,
}

impl Status {
    pub(crate) fn allows_delivery(self) -> bool {
        matches!(self, Self::Unspecified | Self::Accepted | Self::Implemented)
    }
}

pub(crate) fn is_adr(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.contains("/adr") || lower.contains("adr-") || lower.starts_with("adr")
}

fn value_status(value: &str) -> Status {
    let value = value
        .trim()
        .trim_start_matches(['*', '_', '`', '\'', '"', '[']);
    let normalized = value
        .split(|c: char| !c.is_ascii_alphabetic() && c != ' ')
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    if normalized == "in production" || normalized.starts_with("in production ") {
        return Status::Implemented;
    }
    match value
        .split(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "accepted" | "approved" => {
            if accepted_with_amendment(value) {
                Status::Amended
            } else {
                Status::Accepted
            }
        }
        "implemented" | "shipped" => Status::Implemented,
        "superseded" | "deprecated" | "rejected" | "withdrawn" | "obsolete" => Status::Inactive,
        _ => Status::Pending,
    }
}

fn accepted_with_amendment(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "partially superseded by ",
        "superseded in part by ",
        "partly superseded by ",
    ]
    .iter()
    .any(|marker| {
        lower.find(marker).is_some_and(|at| {
            let prefix = lower[..at].trim();
            !prefix.ends_with("not")
                && !prefix.ends_with("may")
                && !prefix.ends_with("might")
                && !prefix.ends_with("if")
        })
    })
}

fn status_label(label: &str) -> bool {
    label.eq_ignore_ascii_case("status") || matches!(label, "状态" | "狀態")
}

fn prose_lines(text: &str, skip_lines: usize) -> impl Iterator<Item = (usize, &str)> {
    let mut fence = None;
    text.lines()
        .enumerate()
        .skip(skip_lines)
        .filter_map(move |(index, line)| {
            let line = line.trim();
            if let Some(marker @ ('`' | '~')) = line.chars().next() {
                let count = line.chars().take_while(|&c| c == marker).count();
                if count >= 3 {
                    match fence {
                        None => fence = Some((marker, count)),
                        Some((open, n)) if open == marker && count >= n && line.len() == count => {
                            fence = None;
                        }
                        _ => (),
                    }
                    return None;
                }
            }
            (fence.is_none() && !line.is_empty()).then_some((index + 1, line))
        })
}

pub(crate) fn status(text: &str) -> Status {
    let metadata = frontmatter_lines(text);
    let mut status = frontmatter_status(metadata.unwrap_or_default());
    let frontmatter_end = metadata.map_or(0, |lines| lines.lines().count() + 2);
    let mut in_status = false;
    let mut saw_status_value = false;
    for (_, line) in prose_lines(text, frontmatter_end) {
        // A Markdown admonition can carry an explicit lifecycle label.
        // Compare the entire label so prose about an option is not metadata.
        if let Some(label) = line
            .strip_prefix(":::")
            .and_then(|directive| directive.strip_suffix(']'))
            .and_then(|directive| directive.rsplit_once('['))
            .map(|(_, label)| label.trim().to_ascii_lowercase())
        {
            match label.as_str() {
                "superseded" | "deprecated" | "rejected" | "withdrawn" | "obsolete" => {
                    return Status::Inactive;
                }
                _ => (),
            }
        }
        let heading = line.trim_start_matches('#');
        if heading != line && heading.starts_with(char::is_whitespace) {
            in_status = status_label(heading.trim().trim_end_matches('#').trim());
            saw_status_value = false;
            continue;
        }
        let field = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .or_else(|| line.strip_prefix("+ "))
            .unwrap_or(line);
        let inline = field.split_once([':', '：']).and_then(|(key, value)| {
            status_label(key.trim().trim_matches(['*', '_']).trim())
                .then_some(value.trim_start_matches(['*', '_']).trim())
        });
        if let Some(value) = inline.filter(|value| !value.is_empty()) {
            // Conflicting declarations cannot establish acceptance.
            status = status.max(value_status(value));
            saw_status_value |= in_status;
        } else if in_status && inline.is_none() {
            let value = value_status(line);
            // Append-only status histories retain the initial disposition.
            // An explicit later invalidation still applies. Other prose
            // after the first state may describe the status of another ADR.
            if value == Status::Inactive {
                return value;
            }
            if !saw_status_value {
                status = status.max(value);
                saw_status_value = true;
            }
        }
    }
    if matches!(status, Status::Accepted | Status::Implemented)
        && has_explicit_partial_replacement(text)
    {
        Status::Amended
    } else {
        status
    }
}

fn has_explicit_partial_replacement(text: &str) -> bool {
    let frontmatter_end =
        frontmatter_lines(text).map_or(0, |metadata| metadata.lines().count() + 2);
    prose_lines(text, frontmatter_end).any(|(_, line)| {
        let lower = line
            .trim()
            .trim_start_matches('>')
            .trim()
            .to_ascii_lowercase();
        [
            "partially superseded by ",
            "superseded in part by ",
            "partly superseded by ",
        ]
        .iter()
        .any(|marker| lower.starts_with(marker))
    })
}

/// Only top-level decision metadata applies to the record itself. A
/// delivery status describes implementation progress, and outgoing
/// `supersedes` entries describe other records.
fn frontmatter_status(metadata: &str) -> Status {
    let mut status = Status::Unspecified;
    let mut lines = metadata.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim().trim_matches(['\'', '"']);
        let value = value.trim();
        let state = match key {
            "superseded_by" | "superseded-by" => Status::Inactive,
            "partially_superseded_by" | "partially-superseded-by" => Status::Pending,
            _ if status_label(key) || matches!(key, "decision-status" | "decision_status") => {
                if !value.is_empty() && !value.starts_with('#') {
                    status = status.max(value_status(value));
                }
                continue;
            }
            _ => continue,
        };
        let declared = if value.is_empty() || value.starts_with('#') {
            // YAML permits both indented and indentless block sequences.
            // A nested mapping or the next top-level key is not our value.
            let mut found = false;
            while let Some(next) = lines.peek().map(|line| line.trim()) {
                if next.is_empty() || next.starts_with('#') {
                    lines.next();
                } else if let Some(item) = next.strip_prefix("- ") {
                    found |= nonempty_replacement(item);
                    lines.next();
                } else {
                    break;
                }
            }
            found
        } else {
            nonempty_replacement(value)
        };
        if declared {
            status = status.max(state);
        }
    }
    status
}

fn nonempty_replacement(value: &str) -> bool {
    let value = value.trim();
    // Only whitespace before '#' starts a plain-scalar comment.
    let value = value
        .find(" #")
        .map_or(value, |start| &value[..start])
        .trim_end();
    if let Some(items) = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return items.split(',').any(replacement_scalar);
    }
    replacement_scalar(value)
}

fn replacement_scalar(value: &str) -> bool {
    let value = value.trim();
    let value = value
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
        .unwrap_or(value)
        .trim();
    !value.starts_with(['#', '{', '[', '|', '>'])
        && !matches!(value, "" | "~")
        && !["null", "false", "none"]
            .iter()
            .any(|empty| value.eq_ignore_ascii_case(empty))
}

pub(crate) struct DecisionRecord<'a> {
    pub line: usize,
    pub title: &'a str,
    pub evidence: String,
    pub search_context: String,
    pub has_decision: bool,
}

fn context_section(heading: &str) -> bool {
    ["context", "context and problem statement"]
        .iter()
        .any(|label| heading.eq_ignore_ascii_case(label))
        || matches!(
            heading,
            "背景" | "背景与问题" | "背景與問題" | "问题" | "問題"
        )
}

fn decision_section(heading: &str) -> bool {
    ["decision", "decision outcome"]
        .iter()
        .any(|label| heading.eq_ignore_ascii_case(label))
        || matches!(heading, "决定" | "決定" | "决策" | "決策" | "裁决" | "裁決")
}

pub(crate) fn decision_record(text: &str) -> Option<DecisionRecord<'_>> {
    let (frontmatter_end, frontmatter_title) = frontmatter(text);
    let mut lines = prose_lines(text, frontmatter_end);
    let (line, title) = if let Some(title) = frontmatter_title {
        title
    } else {
        lines.find_map(|(i, line)| {
            let title = line.strip_prefix("# ")?.trim();
            (!title.is_empty()).then_some((i, title))
        })?
    };
    let mut context = String::new();
    let mut decision = String::new();
    let mut section = "";
    for (_, line) in lines {
        let heading = line.trim_start_matches('#');
        if heading != line && heading.starts_with(char::is_whitespace) {
            section = heading.trim().trim_end_matches('#').trim();
        } else {
            let out = match section {
                title if context_section(title) => &mut context,
                title if decision_section(title) => &mut decision,
                _ => continue,
            };
            // Keep the same summary bound as other document nodes.
            if out.len() < 400 {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    let has_decision = !decision.is_empty();
    let (evidence, search_context) = if !has_decision {
        (context, String::new())
    } else {
        (decision, context)
    };
    Some(DecisionRecord {
        line,
        title,
        evidence: if evidence.is_empty() {
            title.into()
        } else {
            evidence
        },
        search_context,
        has_decision,
    })
}

fn frontmatter_lines(text: &str) -> Option<&str> {
    let (first, rest) = text.split_once('\n')?;
    if first.trim() != "---" {
        return None;
    }
    let mut len = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            return Some(&rest[..len]);
        }
        len += line.len();
    }
    None
}

fn frontmatter(text: &str) -> (usize, Option<(usize, &str)>) {
    let Some(metadata) = frontmatter_lines(text) else {
        return (0, None);
    };
    let mut title = None;
    let mut end = 2;
    for (index, line) in metadata.lines().enumerate() {
        end += 1;
        if let Some(value) = line.strip_prefix("title:") {
            let value = value.trim().trim_matches(['\'', '"']).trim();
            if !value.is_empty() && !matches!(value, "|" | ">") {
                title = Some((index + 2, value));
            }
        }
    }
    (end, title)
}

/// Recognize documents by their own lifecycle and decision section as well
/// as the conventional ADR path form. General Markdown can contain a status
/// field for unrelated reasons.
pub(crate) fn is_decision(path: &str, text: &str) -> bool {
    is_adr(path)
        || (status(text) != Status::Unspecified
            && decision_record(text).is_some_and(|record| record.has_decision))
}

/// Delivery checks the live Markdown file against its indexed bytes and
/// validates lifecycle metadata on recognized decision records.
/// Archival queries can still inspect historical and unreviewed records.
pub fn markdown_adr_current(root: &Path, node: &Node) -> bool {
    let Some(path) = node
        .path
        .as_deref()
        .filter(|p| is_markdown(p) && (node.provenance.source.starts_with("doc:") || is_adr(p)))
    else {
        return true;
    };
    let relative = Path::new(path);
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return false;
    }
    read_project_file(root, &root.join(relative))
        .ok()
        .flatten()
        .is_some_and(|source| {
            node.source_digest.rsplit(':').next()
                == Some(blake3::hash(source.as_bytes()).to_hex().as_str())
                && !memora_storage::sensitive(&source)
                && markdown_adr_allows_source(path, &source)
        })
}

fn is_markdown(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

/// For delivery paths that already read and verified the live file.
pub fn markdown_adr_allows_source(path: &str, source: &str) -> bool {
    !is_markdown(path) || !is_decision(path, source) || status(source).allows_delivery()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_comes_from_metadata_and_contradictions_fail_closed() {
        assert_eq!(status("---\nstatus: accepted\n---"), Status::Accepted);
        assert_eq!(status("**Status:** Approved"), Status::Accepted);
        assert_eq!(
            status("## Status\n\n[Superseded by ADR 12](12.md)"),
            Status::Inactive
        );
        assert_eq!(
            status("## Status\n\nDeprecated in favor of ADR 12"),
            Status::Inactive
        );
        assert_eq!(
            status("Status: Accepted\n\nStatus: Rejected"),
            Status::Inactive
        );
        assert_eq!(status("Status: Draft"), Status::Pending);
        assert_eq!(status("- **Status:** Proposed"), Status::Pending);
        assert_eq!(status("Status: under review"), Status::Pending);
        assert_eq!(
            status(
                "This example was rejected by the migration tests.\n\n```\nStatus: Rejected\n```"
            ),
            Status::Unspecified
        );
    }

    #[test]
    fn localized_decision_sections_separate_current_evidence_from_context() {
        for (label, background, decision) in [
            ("状态", "背景与问题", "决定"),
            ("狀態", "背景與問題", "裁決"),
            ("状态", "问题", "裁决"),
            ("状态", "背景", "决策"),
        ] {
            let doc = format!(
                "# 自動清理\n\n- **{label}：** Accepted\n\n## {background}\n\n旧任务超时。\n\n## {decision}\n\n仅清理已完成的任务。\n\n## 备选方案\n\n清理所有任务。\n"
            );
            let record = decision_record(&doc).unwrap();
            assert_eq!(status(&doc), Status::Accepted);
            assert!(is_decision("docs/design/queue.md", &doc));
            assert_eq!(record.evidence, "仅清理已完成的任务。\n");
            assert_eq!(record.search_context, "旧任务超时。\n");
            let deferred = doc.replace("Accepted", "Deferred");
            assert!(!markdown_adr_allows_source(
                "docs/design/queue.md",
                &deferred
            ));
        }
        assert_eq!(
            status("## 状态\n\nAccepted\n\nSuperseded by 012"),
            Status::Inactive
        );
    }

    #[test]
    fn decision_and_delivery_lifecycles_remain_separate() {
        let document = |metadata: &str| {
            format!(
                "---\n{metadata}\n---\n\n# Buffered delivery\n\n## Decision\n\nQueue the work.\n"
            )
        };
        for metadata in [
            "status: accepted",
            "decision-status: accepted\ndelivery-status: planned",
            "\"decision_status\": approved\nexamples:\n  status: rejected",
        ] {
            assert_eq!(status(&document(metadata)), Status::Accepted, "{metadata}");
        }
        for metadata in [
            "decision-status: deprecated\ndelivery-status: shipped",
            "status: active\nsuperseded-by: replacement.md",
            "status: active\ndecision_status: withdrawn",
        ] {
            assert_eq!(status(&document(metadata)), Status::Inactive, "{metadata}");
        }
        assert_eq!(
            status(&document(
                "decision-status: proposed\ndelivery-status: shipped"
            )),
            Status::Pending
        );
        assert_eq!(
            status(&document("delivery-status: active")),
            Status::Unspecified
        );
        assert_eq!(status(&document("status: active")), Status::Pending);
        assert_eq!(status("Status: Active"), Status::Pending);
        assert_eq!(
            status("Status: implemented (engineering)"),
            Status::Implemented
        );
        assert!(status("Status: shipped").allows_delivery());
        assert_eq!(status("Status: in production"), Status::Implemented);
        assert!(status("Status: in production").allows_delivery());
        assert_eq!(
            status(
                &document("notes: |\n  ```md\n  Status: Active")
                    .replace("## Decision", "Status: Deprecated\n\n## Decision")
            ),
            Status::Inactive
        );
    }

    #[test]
    fn explicit_partial_replacement_blocks_the_old_document() {
        let source = format!(
            "Status: accepted (2026-08-25)\n\n{}\n\n## Decision\n\nUse UTF-8 with newline separators.\n",
            "> Superseded in part by [ADR-0037](0037-ledger-durability-per-test.md): the per-event sync rule is replaced."
        );
        assert_eq!(status(&source), Status::Amended);
        assert!(!markdown_adr_allows_source(
            "docs/en/adr/0003-evidence-format.md",
            &source
        ));
        assert_eq!(
            status("Status: accepted; the old option may be superseded by ADR-14"),
            Status::Accepted
        );
        assert_eq!(
            status("Status: accepted; it is not superseded in part by ADR-14"),
            Status::Accepted
        );
    }

    #[test]
    fn frontmatter_titles_and_admonitions_describe_lifecycle() {
        let active = "---\ntitle: 'Buffered delivery'\nstatus: accepted\n---\n\n## Decision\n\nQueue work until a consumer is present.\n";
        let record = decision_record(active).unwrap();
        assert_eq!((record.line, record.title), (2, "Buffered delivery"));
        assert!(is_decision("docs/notes/014.md", active));
        assert!(markdown_adr_allows_source("docs/notes/014.md", active));
        let superseded = format!("{active}\n:::warning[Superseded]\n\nUse the replacement.\n\n:::");
        assert!(!markdown_adr_allows_source(
            "docs/notes/014.md",
            &superseded
        ));
        let example = format!("{active}\n```md\n:::warning[Superseded]\n```");
        assert!(markdown_adr_allows_source("docs/notes/014.md", &example));
        assert!(!is_decision(
            "docs/notes/summary.md",
            "# Weekly summary\n\nStatus: draft\n\n## Overview\n\nThree jobs finished.\n"
        ));
    }

    #[test]
    fn incoming_replacement_metadata_qualifies_accepted_status() {
        let record = |metadata: &str| {
            format!(
                "---\ntitle: Buffered delivery\nstatus: accepted\n{metadata}\n---\n\n## Decision\n\nQueue work until a consumer is present.\n"
            )
        };
        for metadata in [
            "partially_superseded_by: new.md",
            "partially-superseded-by: [new.md, newer.md]",
            "partially_superseded_by: # later decisions\n  - 'new.md'",
            "partially_superseded_by:\n- new.md",
        ] {
            let source = record(metadata);
            assert_eq!(status(&source), Status::Pending, "{metadata}");
            assert!(!markdown_adr_allows_source("docs/notes/014.md", &source));
        }
        let source = record("partially_superseded_by: older.md\nsuperseded_by: [new.md]");
        assert_eq!(status(&source), Status::Inactive);
        assert!(!markdown_adr_allows_source("docs/adr/014.md", &source));
        for metadata in [
            "supersedes: new.md",
            "partially_supersedes:\n  - new.md",
            "partially_superseded_by: [] # none yet",
            "partially_superseded_by: [null, '']",
            "superseded-by: null",
            "superseded_by:\ndecision_owner: architecture",
            "example: |-\n  partially_superseded_by: sample.md",
        ] {
            assert_eq!(status(&record(metadata)), Status::Accepted, "{metadata}");
        }
        assert_eq!(
            status(&format!(
                "{}\n## Example\n\npartially_superseded_by: sample.md",
                record("")
            )),
            Status::Accepted
        );
    }

    #[test]
    fn status_histories_cannot_keep_invalidated_decisions_current() {
        for event in [
            "Superseded by [the later decision](010.md)",
            "**Withdrawn** after security review",
            "Deprecated (2025-04-04)",
        ] {
            let document =
                format!("# Deferred reconciliation\n\n## Status\n\nAccepted\n\n{event}\n");
            assert!(!markdown_adr_allows_source("docs/adr/002.md", &document));
        }
        let current = "# Deferred reconciliation\n\n## Status\n\nAccepted\n\nSupersedes ADR 1.\n\n## Context\n\nRejected states in the old protocol remain relevant.";
        assert!(markdown_adr_allows_source("docs/adr/002.md", current));
    }
}
