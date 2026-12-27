//! Preserve bounded source lines submitted from a prior tool read. Git can
//! corroborate the lines, but cannot attest to the caller's read event.

use crate::git::{
    literal_tree_entries, local_checkout_head, local_git_output, local_read_head,
    regular_tree_entry,
};
use crate::validate;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const SOURCE_OBSERVATIONS: &str = "source_observations";
pub const SOURCE_READ_UNAVAILABLE: &str = "source_observation_unavailable";

// Use the same record cap as historical validation. Keep snippets smaller
// than the ordinary Context Pack so several reads can fit beside task state.
const MAX_READS: usize = 20;
const MAX_READ_BYTES: usize = 2_048;
// Historical reads are for source excerpts. Avoid loading large Git blobs.
const MAX_BLOB_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistoricalSourceRead {
    pub read_ref: String,
    pub source_commit: String,
    pub path: String,
    pub start_line: usize,
    pub lines: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SourceObservation {
    /// The caller supplied this read, and its selected lines matched the
    /// committed source at capture. The record makes no current-source claim.
    pub reported_read: HistoricalSourceRead,
}

pub(crate) fn validate_source_reads(reads: &[HistoricalSourceRead]) -> Result<()> {
    ensure!(reads.len() <= MAX_READS, "too many historical source reads");
    let mut seen = BTreeSet::new();
    for read in reads {
        validate::portable_id(&read.read_ref)?;
        validate::git_object_id(Some(&read.source_commit), "source read commit")?;
        ensure!(
            matches!(read.source_commit.len(), 40 | 64),
            "source read requires a full commit id"
        );
        validate::project_relative_path(&read.path)?;
        ensure!(
            !read.path.chars().any(char::is_control)
                && read
                    .path
                    .split('/')
                    .all(|part| !matches!(part, "" | "." | "..")
                        && !part.eq_ignore_ascii_case(".git")),
            "source read requires a normalized project-relative path"
        );
        ensure!(
            read.start_line > 0
                && !read.lines.is_empty()
                && read.start_line.checked_add(read.lines.len() - 1).is_some(),
            "source read requires a valid one-based line range"
        );
        let bytes = read.lines.iter().try_fold(0usize, |size, line| {
            size.checked_add(line.len())?.checked_add(1)
        });
        ensure!(
            bytes.is_some_and(|size| size <= MAX_READ_BYTES)
                && read
                    .lines
                    .iter()
                    .all(|line| !line.contains(['\n', '\r', '\0']))
                && read.lines.iter().any(|line| !line.trim().is_empty()),
            "source read requires complete text lines within the excerpt budget"
        );
        ensure!(
            !memora_storage::sensitive(&read.lines.join("\n"))
                && !read
                    .lines
                    .iter()
                    .any(|line| memora_storage::sensitive(line)),
            "possible secret in historical source read"
        );
        ensure!(
            seen.insert((&read.path, read.start_line, read.lines.len())),
            "duplicate historical source read range"
        );
    }
    Ok(())
}

pub fn capture_source_reads(
    repo: &Path,
    reads: &[HistoricalSourceRead],
    allowed: impl Fn(&str, &str, usize, &[String]) -> bool,
) -> Result<Vec<SourceObservation>> {
    validate_source_reads(reads)?;
    if reads.is_empty() {
        return Ok(Vec::new());
    }
    let Some(head) = local_checkout_head(repo) else {
        return Ok(Vec::new());
    };
    // Seal before switching checkouts. In particular, do not look up a
    // supplied future object that is already present in the local store.
    let declared: Vec<_> = reads
        .iter()
        .filter(|read| read.source_commit.eq_ignore_ascii_case(&head))
        .collect();
    if declared.is_empty() {
        return Ok(Vec::new());
    }
    let paths: BTreeSet<_> = declared.iter().map(|read| read.path.as_str()).collect();
    let Some(entries) = literal_tree_entries(repo, &head, paths.iter().copied()) else {
        return Ok(Vec::new());
    };
    let objects: BTreeMap<_, _> = entries
        .split(|byte| *byte == 0)
        .filter_map(regular_tree_entry)
        .filter(|(path, _)| paths.contains(path))
        .collect();
    // Process one blob at a time. Several selected ranges can share a file.
    let mut observed = Vec::new();
    let mut ordered: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (index, read) in declared.into_iter().enumerate() {
        if let Some(oid) = objects.get(read.path.as_str()) {
            ordered.entry(*oid).or_default().push((index, read));
        }
    }
    for (oid, ranges) in ordered {
        let Some(text) = source_blob(repo, oid) else {
            continue;
        };
        for (index, read) in ranges {
            if text
                .lines()
                .skip(read.start_line - 1)
                .take(read.lines.len())
                .eq(read.lines.iter().map(String::as_str))
                && allowed(&read.path, &text, read.start_line, &read.lines)
            {
                let mut read = read.clone();
                read.source_commit.clone_from(&head);
                observed.push((
                    index,
                    SourceObservation {
                        reported_read: read,
                    },
                ));
            }
        }
    }
    if local_read_head(repo).as_deref() != Some(&head) {
        return Ok(Vec::new());
    }
    observed.sort_unstable_by_key(|(index, _)| *index);
    Ok(observed
        .into_iter()
        .map(|(_, observation)| observation)
        .collect())
}

fn source_blob(repo: &Path, oid: &str) -> Option<String> {
    let size = local_git_output(repo, &["cat-file", "-s", oid])?;
    let size = std::str::from_utf8(&size)
        .ok()?
        .trim()
        .parse::<usize>()
        .ok()?;
    if size > MAX_BLOB_BYTES {
        return None;
    }
    let bytes = local_git_output(repo, &["cat-file", "blob", oid])?;
    if bytes.len() != size || bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_malformed_or_sensitive_reports_before_capture() {
        let read = HistoricalSourceRead {
            read_ref: "call-abc_123".into(),
            source_commit: "7".repeat(40),
            path: "src/module[1].rs".into(),
            start_line: 1,
            lines: vec!["    value();".into()],
        };
        assert!(validate_source_reads(std::slice::from_ref(&read)).is_ok());
        for invalid in [
            HistoricalSourceRead {
                read_ref: "../trace".into(),
                ..read.clone()
            },
            HistoricalSourceRead {
                path: "src/.GIT/source".into(),
                ..read.clone()
            },
            HistoricalSourceRead {
                source_commit: "1234567".into(),
                ..read.clone()
            },
            HistoricalSourceRead {
                start_line: 0,
                ..read.clone()
            },
            HistoricalSourceRead {
                start_line: usize::MAX,
                lines: vec!["a".into(), "b".into()],
                ..read.clone()
            },
            HistoricalSourceRead {
                lines: vec!["a\nb".into()],
                ..read.clone()
            },
            HistoricalSourceRead {
                lines: vec!["password='secret'".into()],
                ..read.clone()
            },
            HistoricalSourceRead {
                lines: vec!["a".repeat(MAX_READ_BYTES + 1)],
                ..read.clone()
            },
        ] {
            assert!(validate_source_reads(&[invalid]).is_err());
        }
        assert!(validate_source_reads(&[read.clone(), read]).is_err());
    }
}
