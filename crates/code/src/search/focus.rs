//! Issue reports often bury the operation under reproduction steps. Keep
//! the raw task for exact matches, passages and full-text recall. Retrieve
//! the heading and late diagnostics independently without extra model calls.
use super::{CodeIndex, Scores, query, terms};
use anyhow::Result;
use std::collections::BTreeSet;

pub(super) struct Focus<'a> {
    title: &'a str,
    detail: String,
    clues: String,
}

fn prefix(s: &str, n: usize) -> &str {
    &s[..s.floor_char_boundary(n.min(s.len()))]
}

impl<'a> Focus<'a> {
    pub(super) fn split(task: &'a str) -> Option<(&'a str, impl Iterator<Item = &'a str>)> {
        if task.len() < 512 {
            return None;
        }
        let mut lines = task
            .lines()
            .flat_map(|line| line.split("\\n"))
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("<!--"));
        let title = lines.find(|s| s.len() >= 12)?;
        // Long paragraphs and numbered outlines do not have a distinct title.
        if title.len() > 240 || title.starts_with("1. ") || title.starts_with("1) ") {
            return None;
        }
        Some((title, lines))
    }

    pub(super) fn parse(task: &'a str) -> Option<Self> {
        let (title, lines) = Self::split(task)?;
        let mut identifiers = Vec::new();
        let mut detail = String::new();
        let mut error = None;
        for line in lines {
            if line.starts_with("- [x]") || line.starts_with("- [ ]") {
                continue;
            }
            let lower = line.to_ascii_lowercase();
            if [
                "error:",
                "exception:",
                "panic:",
                "panicked at",
                "failed:",
                "报错",
                "异常",
            ]
            .iter()
            .any(|s| lower.contains(s))
            {
                error = Some(prefix(line, 160));
            }
            if detail.len() < 240 && line.len() >= 24 {
                detail.push(' ');
                detail.push_str(prefix(line, 240 - detail.len()));
            }
            for word in line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
                if identifiers.len() == 6 {
                    break;
                }
                let identifier =
                    word.contains('_') || word.bytes().skip(1).any(|b| b.is_ascii_uppercase());
                if (4..=48).contains(&word.len())
                    && identifier
                    && !title.contains(word)
                    && !identifiers.contains(&word)
                {
                    identifiers.push(word);
                }
            }
        }
        let clues = format!("{} {}", error.unwrap_or_default(), identifiers.join(" "));
        Some(Self {
            title,
            detail,
            clues,
        })
    }

    #[cfg(any(test, feature = "local-model"))]
    pub(super) fn dense(&self) -> String {
        format!("{}{}\n{}", self.title, self.detail, self.clues)
    }

    pub(super) fn retrieve(&self, index: &CodeIndex<'_>, scores: &mut Scores) -> Result<()> {
        let lookup = index.document_lookup()?;
        let support = if self.clues.trim().is_empty() {
            self.detail.as_str()
        } else {
            self.clues.as_str()
        };
        for (text, weight) in [(self.title, 1.25), (support, 0.4)] {
            let q = query(text);
            if q.is_empty() {
                continue;
            }
            for (i, id) in index.definition_ids(lookup, &q)?.into_iter().enumerate() {
                scores.entry(id).or_default().focus += weight * (10. / (10 + i) as f32);
            }
        }
        Ok(())
    }

    pub(super) fn stems(&self) -> BTreeSet<String> {
        terms(self.title)
            .split_whitespace()
            .filter(|w| {
                w.len() >= 5
                    && !matches!(
                        *w,
                        "index" | "tests" | "error" | "utils" | "using" | "issue"
                    )
            })
            .map(str::to_owned)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_late_diagnostic_after_reproduction_noise() {
        let text = format!(
            "## Title:\nMissing account preferences\n{}\nReadError: invalid token\nloadCache()",
            "ignored body ".repeat(180)
        );
        let focus = Focus::parse(&text).unwrap();
        assert_eq!(focus.title, "Missing account preferences");
        assert!(focus.detail.len() <= 240);
        assert!(focus.dense().contains("ReadError: invalid token"));
        assert!(focus.clues.contains("loadCache"));
        assert!(Focus::parse("simple query").is_none());
        assert!(Focus::parse(&"界".repeat(190)).is_none());
        assert_eq!(prefix("文字", 5), "文");
    }
}
