//! Compare small, explicit historical assertions against executable syntax.
//! Never infer a deletion from a parse error, missing file or ambiguous site.
use crate::{GitRepo, navigation, parse};
use anyhow::Result;
use std::{collections::BTreeMap, path::Path};
use tree_sitter::{Node, Parser};

pub struct Assertion {
    pub snippet: String,
    pub symbol: Option<String>,
}

pub enum Outcome {
    Intact,
    Uncertain,
    Suspect {
        kind: &'static str,
        line: usize,
        current: String,
    },
}

#[derive(Default)]
struct Sites {
    writes: Vec<Write>,
    reads: BTreeMap<String, Vec<(usize, String)>>,
    literals: Vec<(usize, String, String)>,
}

struct Write {
    line: usize,
    symbol: String,
    guard: String,
    lhs: String,
    rhs: String,
}

fn text<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}

fn compact(s: &str) -> String {
    // Keep spaces inside strings significant.
    let mut quote = None;
    let mut escape = false;
    s.chars()
        .filter(|&c| {
            if let Some(q) = quote {
                if !escape && c == q {
                    quote = None;
                }
                escape = !escape && c == '\\';
                true
            } else {
                if matches!(c, '\'' | '"' | '`') {
                    quote = Some(c);
                }
                !c.is_whitespace()
            }
        })
        .collect()
}

fn walk(
    n: Node<'_>,
    src: &str,
    symbol: &str,
    guard: &str,
    depth: usize,
    sites: &mut Sites,
) -> Option<()> {
    if depth > 128 || sites.writes.len() + sites.reads.len() + sites.literals.len() > 16384 {
        return None;
    }
    let symbol = if parse::function_boundary(n) {
        n.child_by_field_name("name")
            .map_or("", |name| text(name, src))
    } else {
        symbol
    };
    let line = n.start_position().row + 1;
    let code = text(n, src);
    match n.kind() {
        "assignment"
        | "assignment_statement"
        | "assignment_expression"
        | "short_var_declaration"
        | "let_declaration"
        | "variable_declarator"
        | "init_declarator" => {
            let lhs = n
                .child_by_field_name("left")
                .or_else(|| n.child_by_field_name("name"))
                .or_else(|| n.child_by_field_name("pattern"))
                .or_else(|| n.child_by_field_name("declarator"));
            let rhs = n
                .child_by_field_name("right")
                .or_else(|| n.child_by_field_name("value"));
            if let (Some(lhs), Some(rhs)) = (lhs, rhs) {
                if code.len() > 2048 {
                    return None;
                }
                if matches!(src[lhs.end_byte()..rhs.start_byte()].trim(), "=" | ":=") {
                    sites.writes.push(Write {
                        line,
                        symbol: symbol.into(),
                        guard: guard.into(),
                        lhs: compact(text(lhs, src)),
                        rhs: compact(text(rhs, src)),
                    });
                }
            }
        }
        "field_expression"
        | "attribute"
        | "member_expression"
        | "selector_expression"
        | "field_access"
        | "identifier"
            if code.len() < 192 =>
        {
            sites
                .reads
                .entry(compact(code))
                .or_default()
                .push((line, symbol.into()));
        }
        "string" | "string_literal" | "interpreted_string_literal" | "raw_string_literal"
            if code.len() < 512 =>
        {
            sites.literals.push((line, symbol.into(), code.to_owned()));
        }
        _ => {}
    }
    let condition = n
        .child_by_field_name("condition")
        .filter(|_| matches!(n.kind(), "if_statement" | "if_expression"));
    let mut cursor = n.walk();
    for child in n.named_children(&mut cursor) {
        let branch;
        let next =
            if let Some(cond) = condition.filter(|cond| child.start_byte() >= cond.end_byte()) {
                if cond.byte_range().len() > 512 || guard.len() > 1024 {
                    return None;
                }
                let inverse = n.child_by_field_name("alternative") == Some(child);
                branch = format!(
                    "{guard}{}{}",
                    if inverse { "else:" } else { "" },
                    normalize_guard(text(cond, src))
                );
                &branch
            } else {
                guard
            };
        walk(child, src, symbol, next, depth + 1, sites)?;
    }
    Some(())
}

fn normalize_guard(s: &str) -> String {
    let s = s.trim();
    compact(
        s.strip_prefix('(')
            .and_then(|v| v.strip_suffix(')'))
            .unwrap_or(s),
    )
}

fn identifier(s: &str) -> bool {
    s.split('.').all(|part| {
        part.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && part.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

fn check(sites: &Sites, a: &Assertion, deleted: bool, src: &str) -> Outcome {
    let scoped = |name: &str| a.symbol.as_ref().is_none_or(|s| s == name);
    let suspect = |kind, line: usize, guard: &str| {
        let Some(code) = src.lines().nth(line - 1).map(str::trim) else {
            return Outcome::Uncertain;
        };
        let current = if guard.is_empty() {
            code.into()
        } else {
            format!("if {guard} → {code}")
        };
        if current.len() > 1024 || memora_storage::sensitive(&current) {
            return Outcome::Uncertain;
        }
        Outcome::Suspect {
            kind,
            line,
            current,
        }
    };
    let input = a.snippet.trim().trim_end_matches(';');
    let (guard, body) = if let Some(rest) = input.strip_prefix("if ") {
        let Some((guard, stmt)) = rest.split_once(['{', ':']) else {
            return Outcome::Uncertain;
        };
        (
            Some(normalize_guard(guard)),
            stmt.trim_end_matches('}').trim().trim_end_matches(';'),
        )
    } else {
        (None, input)
    };
    if let Some((lhs, rhs)) = body.split_once('=') {
        let lhs = compact(
            lhs.trim_end_matches(':')
                .trim()
                .strip_prefix("let ")
                .unwrap_or(lhs.trim_end_matches(':')),
        );
        let rhs = compact(rhs);
        if !identifier(&lhs) || rhs.is_empty() || rhs.starts_with(['=', '>']) {
            return Outcome::Uncertain;
        }
        let mut matches = sites
            .writes
            .iter()
            .filter(|w| w.lhs == lhs && scoped(&w.symbol));
        let Some(w) = matches.next() else {
            if deleted
                && lhs.contains('.')
                && let Some(reads) = sites.reads.get(&lhs)
                && let Some((line, _)) = reads.iter().find(|(_, s)| scoped(s))
            {
                return suspect("missing_write", *line, "");
            }
            return Outcome::Uncertain;
        };
        if matches.next().is_some() {
            return Outcome::Uncertain;
        }
        if guard.is_some_and(|g| g != w.guard) {
            return suspect("condition_changed", w.line, &w.guard);
        }
        if w.rhs == rhs {
            return Outcome::Intact;
        }
        // A vanished identifier replaced by another identifier may just have been renamed.
        if identifier(&rhs)
            && identifier(&w.rhs)
            && !sites.reads.contains_key(&rhs)
            && !matches!(rhs.as_str(), "true" | "false" | "nil" | "null" | "None")
        {
            return Outcome::Uncertain;
        }
        return suspect("value_changed", w.line, &w.guard);
    }
    let Some((var, suffix)) = body.split_once('+') else {
        return Outcome::Uncertain;
    };
    let var = var.trim();
    let Some(suffix) = suffix
        .trim()
        .strip_prefix('"')
        .and_then(|x| x.strip_suffix('"'))
    else {
        return Outcome::Uncertain;
    };
    if !identifier(var) || suffix.len() < 4 {
        return Outcome::Uncertain;
    }
    let mut literals = sites
        .literals
        .iter()
        .filter(|(_, sym, value)| scoped(sym) && value.ends_with(&format!("{suffix}\"")));
    let Some((line, _, value)) = literals.next() else {
        return Outcome::Uncertain;
    };
    if literals.next().is_some() {
        return Outcome::Uncertain;
    }
    if value.len() > suffix.len() + 2 {
        return suspect("operand_changed", *line, "");
    }
    if src
        .lines()
        .nth(line - 1)
        .is_some_and(|code| compact(code).contains(&compact(input)))
    {
        Outcome::Intact
    } else {
        Outcome::Uncertain
    }
}

/// The caller supplies explicit paths. Read only visible tracked files from
/// this project, once per batch, irrespective of the presence of a Git diff.
pub fn compare(
    repo: &GitRepo,
    batches: &BTreeMap<String, Vec<Assertion>>,
    deleted: bool,
) -> Result<BTreeMap<String, Vec<Outcome>>> {
    let allowed = repo.evidence_paths()?;
    let mut output = BTreeMap::new();
    for (path, claims) in batches {
        if !allowed.contains(path) || memora_storage::sensitive(path) {
            continue;
        }
        let Some(language) = parse::grammar(Path::new(path)) else {
            continue;
        };
        let Some(src) = crate::read(repo.root(), path)? else {
            continue;
        };
        if !navigation::admissible(path, &src) || memora_storage::sensitive(&src) {
            continue;
        }
        let mut parser = Parser::new();
        parser.set_language(&language)?;
        let Some(tree) = parser.parse(&src, None) else {
            continue;
        };
        let mut sites = Sites::default();
        if tree.root_node().has_error()
            || walk(tree.root_node(), &src, "", "", 0, &mut sites).is_none()
        {
            continue;
        }
        output.insert(
            path.clone(),
            claims
                .iter()
                .map(|a| check(&sites, a, deleted, &src))
                .collect(),
        );
    }
    Ok(output)
}
