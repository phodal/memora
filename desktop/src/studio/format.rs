//! Display text shared with the browser workbench.
use serde_json::Value;

pub fn comma(n: i64) -> String {
    let negative = n < 0;
    let digits = n.abs().to_string();
    let mut out = String::new();
    for (index, ch) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    let mut out: String = out.chars().rev().collect();
    if negative {
        out.insert(0, '-');
    }
    out
}

pub fn kind(name: &str) -> &'static str {
    match name {
        "preference" => "用户偏好",
        "constraint" => "项目约束",
        "decision" => "技术决策",
        "procedural" => "操作方法",
        "semantic" => "知识事实",
        "episodic" => "会话经历",
        "closed_negative" => "已否决方案",
        _ => "记忆",
    }
}

pub fn state(name: &str) -> &'static str {
    match name {
        "source" => "原始资料",
        "pending" => "待审核",
        "active" => "已采纳",
        "rejected" => "已拒绝",
        "revoked" => "已撤回",
        "superseded" => "已替代",
        "expired" => "已过期",
        "stale" => "来源失效",
        _ => "记录",
    }
}

pub fn agent(name: &str) -> String {
    match name {
        "codex" => "Codex".into(),
        "claude" => "Claude Code".into(),
        "cursor" => "Cursor".into(),
        "opencode" => "OpenCode".into(),
        "qoder" => "Qoder".into(),
        "pi" => "Pi".into(),
        "project" => "项目规则".into(),
        "local" => "本地".into(),
        other => other.to_string(),
    }
}

pub fn role(name: &str) -> String {
    match name {
        "user" => "用户".into(),
        "assistant" => "助手".into(),
        "document" => "文档".into(),
        "author" => "作者".into(),
        other => other.to_string(),
    }
}

pub fn epoch(value: &Value) -> Option<i64> {
    let number = value
        .as_i64()
        .or_else(|| value.as_u64().map(|n| n as i64))
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))?;
    Some(if number.abs() < 100_000_000_000 {
        number
    } else {
        number / 1000
    })
}

pub fn when(value: &Value, short: bool) -> String {
    let Some(seconds) = epoch(value) else {
        return value
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or("—")
            .to_string();
    };
    let Some((_, month, day, hour, minute)) = local_parts(seconds) else {
        return "—".into();
    };
    if short {
        format!("{month}月{day}日")
    } else {
        format!("{month}月{day}日 {hour:02}:{minute:02}")
    }
}

pub fn same_day(seconds: i64, now: i64) -> bool {
    match (local_parts(seconds), local_parts(now)) {
        (Some(left), Some(right)) => left.0 == right.0 && left.1 == right.1 && left.2 == right.2,
        _ => false,
    }
}

fn local_parts(seconds: i64) -> Option<(i32, i32, i32, i32, i32)> {
    #[repr(C)]
    struct Tm {
        sec: i32,
        min: i32,
        hour: i32,
        mday: i32,
        mon: i32,
        year: i32,
        wday: i32,
        yday: i32,
        isdst: i32,
        gmtoff: i64,
        zone: *const i8,
    }
    unsafe extern "C" {
        fn localtime_r(time: *const i64, out: *mut Tm) -> *mut Tm;
    }
    unsafe {
        let mut out = std::mem::zeroed();
        if localtime_r(&seconds, &mut out).is_null() {
            return None;
        }
        Some((out.year + 1900, out.mon + 1, out.mday, out.hour, out.min))
    }
}

pub fn project_label(projects: &[Value], id: i64) -> String {
    let Some(project) = projects.iter().find(|item| item["id"].as_i64() == Some(id)) else {
        return String::new();
    };
    let path = project["path"].as_str().unwrap_or("");
    let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    for depth in 1..=parts.len() {
        let suffix = parts[parts.len() - depth..].join("/");
        let duplicated = projects.iter().any(|other| {
            other["id"].as_i64() != Some(id)
                && other["path"]
                    .as_str()
                    .is_some_and(|path| path.ends_with(&format!("/{suffix}")))
        });
        if !duplicated {
            return suffix;
        }
    }
    path.to_string()
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn organize_progress(progress: &Value) -> String {
    let total = progress["total"].as_u64().unwrap_or(0);
    let done = progress["done"].as_u64().unwrap_or(0);
    if total == 0 {
        "正在读取本机记录…".into()
    } else if done + 1 == total {
        "正在核对出处…".into()
    } else if done + 2 == total {
        "正在合并相似做法…".into()
    } else {
        format!("本机提炼中 · {done} / {} 批", total.saturating_sub(2))
    }
}

pub fn preview(text: &str, limit: usize) -> String {
    let mut out = String::new();
    for (index, ch) in text.chars().enumerate() {
        if index == limit {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_and_project_names_match_the_browser() {
        assert_eq!(comma(1200), "1,200");
        assert_eq!(comma(-12), "-12");
        let projects = vec![
            json!({"id": 1, "path": "/work/atlas"}),
            json!({"id": 2, "path": "/other/atlas"}),
        ];
        assert_eq!(project_label(&projects, 1), "work/atlas");
        assert_eq!(kind("decision"), "技术决策");
        assert_eq!(state("active"), "已采纳");
    }
}
