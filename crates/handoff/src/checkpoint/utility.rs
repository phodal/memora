//! Internal checkpoint utility operations.

use super::*;

pub(super) fn checkpoint_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkCheckpoint> {
    Ok(WorkCheckpoint {
        id: row.get(0)?,
        project: row.get(1)?,
        work_item_id: row.get(2)?,
        intent: row.get(3)?,
        branch: row.get(4)?,
        review_status: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        source: row.get(8)?,
        external_id: row.get(9)?,
        cwd: row.get(10)?,
    })
}

pub(super) fn validate_checkpoint_id(id: &str) -> Result<()> {
    validate::text(id, "checkpoint id", 128, true)?;
    ensure!(
        id.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')),
        "checkpoint id contains invalid characters"
    );
    Ok(())
}

pub(super) fn is_real_session_id(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("native")
}

pub(super) fn trailer_value(line: &str, key: &str) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    let prefix = format!("{}:", key.to_ascii_lowercase());
    let rest = lower.strip_prefix(&prefix)?;
    let start = line.len() - rest.len();
    let value = line[start..].trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

pub(super) fn file_overlap(left: &[String], right: &[String]) -> bool {
    let right: BTreeSet<&str> = right.iter().map(String::as_str).collect();
    left.iter().any(|path| right.contains(path.as_str()))
}

pub(super) fn cwd_matches(cwd: Option<&str>, project: &str) -> bool {
    cwd.is_some_and(|cwd| cwd == project)
}

pub(super) fn excerpt(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

pub fn parse_event_time(value: &str) -> Option<i64> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(raw) = trimmed.parse::<i64>() {
        return Some(normalize_epoch(raw));
    }
    parse_rfc3339(trimmed)
}

pub(super) fn parse_time(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    if let Some(secs) = value.as_i64() {
        return Some(normalize_epoch(secs));
    }
    parse_event_time(value.as_str()?)
}

pub(super) fn normalize_epoch(raw: i64) -> i64 {
    if raw >= 1_000_000_000_000 {
        raw / 1000
    } else {
        raw
    }
}

pub(super) fn parse_rfc3339(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let year: i32 = value.get(0..4)?.parse().ok()?;
    let month: u32 = value.get(5..7)?.parse().ok()?;
    let day: u32 = value.get(8..10)?.parse().ok()?;
    if !matches!(bytes.get(4), Some(b'-'))
        || !matches!(bytes.get(7), Some(b'-'))
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || !matches!(bytes.get(13), Some(b':'))
        || !matches!(bytes.get(16), Some(b':'))
    {
        return None;
    }
    let hour: u32 = value.get(11..13)?.parse().ok()?;
    let minute: u32 = value.get(14..16)?.parse().ok()?;
    let second: u32 = value.get(17..19)?.parse().ok()?;
    if month == 0 || month > 12 || day == 0 || day > 31 || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut rest = &value[19..];
    if rest.starts_with('.') {
        let digits = rest[1..]
            .chars()
            .take_while(|ch| ch.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        rest = &rest[1 + digits..];
    }
    let offset = if rest.eq_ignore_ascii_case("Z") {
        0
    } else if rest.len() == 6
        && matches!(rest.as_bytes()[0], b'+' | b'-')
        && rest.as_bytes()[3] == b':'
    {
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let oh: i64 = rest.get(1..3)?.parse().ok()?;
        let om: i64 = rest.get(4..6)?.parse().ok()?;
        if oh > 23 || om > 59 {
            return None;
        }
        sign * (oh * 3600 + om * 60)
    } else {
        return None;
    };
    let days = days_from_civil(year, month, day)?;
    Some(
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
            - offset,
    )
}

pub(super) fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    let mut y = i64::from(year);
    let m = i64::from(month);
    let d = i64::from(day);
    y -= i64::from(m <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

pub(super) fn like_escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

pub(super) fn rev_exists(repo: &Path, rev: &str) -> bool {
    git_stdout(repo, &["rev-parse", "--verify", "--quiet", rev]).is_ok()
}

pub(super) fn list_tree(repo: &Path, rev: &str) -> Result<Vec<String>> {
    validate_rev(rev)?;
    let raw = git_stdout(repo, &["ls-tree", "-r", "--name-only", rev])?;
    Ok(String::from_utf8(raw)
        .context("git ls-tree is not UTF-8")?
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect())
}

pub(super) fn read_text(repo: &Path, rev: &str, path: &str) -> Result<String> {
    validate_rev(rev)?;
    validate_tree_path(path)?;
    let spec = format!("{rev}:{path}");
    let raw = git_stdout(repo, &["show", &spec])?;
    String::from_utf8(raw).context("checkpoint blob is not UTF-8")
}

pub(super) fn read_json(repo: &Path, rev: &str, path: &str) -> Result<Value> {
    Ok(serde_json::from_str(&read_text(repo, rev, path)?)?)
}

pub(super) fn validate_rev(rev: &str) -> Result<()> {
    ensure!(
        !rev.is_empty()
            && !rev.starts_with('-')
            && !rev.contains('\0')
            && !rev.contains('\n')
            && rev.len() <= 256,
        "invalid git revision"
    );
    Ok(())
}

pub(super) fn validate_tree_path(path: &str) -> Result<()> {
    ensure!(
        !path.is_empty()
            && !path.starts_with('-')
            && !path.contains('\0')
            && !path.contains("..")
            && !path.starts_with('/'),
        "invalid checkpoint path"
    );
    Ok(())
}

pub(super) fn join_root(root: &str, path: &str) -> String {
    if root.is_empty() {
        path.to_string()
    } else {
        format!("{root}/{path}")
    }
}
