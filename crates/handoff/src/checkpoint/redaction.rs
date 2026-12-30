//! Internal checkpoint redaction operations.

use super::*;

pub fn redact_mcp(mut view: CheckpointView) -> CheckpointView {
    view.checkpoint.cwd = None;
    view.checkpoint.project = String::new();
    for slice in &mut view.slices {
        slice.evidence_path = None;
        slice.cwd = None;
    }
    for commit in &mut view.commits {
        if commit
            .repo
            .as_deref()
            .is_some_and(|repo| repo.contains('/') || repo.contains('\\'))
        {
            commit.repo = None;
        }
    }
    for validation in &mut view.validations {
        if validation
            .command
            .as_deref()
            .is_some_and(looks_like_local_path)
        {
            validation.command = Some("redacted_local_path".into());
        }
        if validation
            .evidence_ref
            .as_deref()
            .is_some_and(looks_like_local_path)
        {
            validation.evidence_ref = Some("redacted_local_path".into());
        }
    }
    view
}

pub(crate) fn looks_like_local_path(value: &str) -> bool {
    contains_local_fs_path(value)
}

pub(crate) fn contains_local_fs_path(value: &str) -> bool {
    if value.contains(":\\") {
        return true;
    }
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if is_windows_drive_path(bytes, index) {
            return true;
        }
        if is_home_path(bytes, index) && unix_path_boundary(bytes, index) {
            return true;
        }
        if bytes[index] == b'/'
            && unix_path_boundary(bytes, index)
            && unix_absolute_path(bytes, index)
        {
            return true;
        }
        index += 1;
    }
    false
}

fn is_home_path(bytes: &[u8], index: usize) -> bool {
    index + 1 < bytes.len() && bytes[index] == b'~' && bytes[index + 1] == b'/'
}

fn unix_path_boundary(bytes: &[u8], index: usize) -> bool {
    if index == 0 {
        return true;
    }
    let previous = bytes[index - 1];
    if previous == b'/' {
        return false;
    }
    if index >= 2 && bytes[index - 1] == b'/' && bytes[index - 2] == b':' {
        return false;
    }
    !(previous.is_ascii_alphanumeric() || matches!(previous, b'.' | b'_' | b'-' | b':'))
}

fn unix_absolute_path(bytes: &[u8], index: usize) -> bool {
    let rest = &bytes[index + 1..];
    let mut saw_segment = false;
    let mut saw_slash = false;
    for byte in rest {
        if *byte == b'/' {
            if saw_segment {
                saw_slash = true;
            }
            continue;
        }
        if byte.is_ascii_whitespace()
            || matches!(*byte, b'"' | b'\'' | b'`' | b',' | b';' | b')' | b']')
        {
            break;
        }
        saw_segment = true;
        if saw_slash {
            return true;
        }
    }
    saw_segment
}

fn is_windows_drive_path(bytes: &[u8], index: usize) -> bool {
    index + 2 < bytes.len()
        && bytes[index].is_ascii_alphabetic()
        && bytes[index + 1] == b':'
        && matches!(bytes[index + 2], b'\\' | b'/')
        && (index == 0 || !bytes[index - 1].is_ascii_alphanumeric())
}
