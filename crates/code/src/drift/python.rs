//! Retry only mismatching Python function anchors. This never changes the
//! indexed syntax, snapshots, graph, or the persisted ast1 fingerprint.
use super::{LiveSymbol, LocusRef, file_digest_bytes, read_worktree_bytes};
use crate::lang;
use tree_sitter::Node;

pub(super) fn equivalent(
    locus: &LocusRef,
    current: &LiveSymbol,
    project: &str,
    digest: &str,
) -> bool {
    if !current.path.ends_with(".py") || !lang::is_versioned_body_hash(&locus.body_hash) {
        return false;
    }
    let Some(bytes) = read_worktree_bytes(project, &current.path) else {
        return false;
    };
    if file_digest_bytes(&bytes) != digest {
        return false;
    }
    std::str::from_utf8(&bytes)
        .ok()
        .and_then(|src| compare(locus, current, src))
        == Some(true)
}

fn compare(locus: &LocusRef, current: &LiveSymbol, src: &str) -> Option<bool> {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(src, None)?;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let mut stack = vec![root];
    let mut found = None;
    while let Some(node) = stack.pop() {
        if node.kind() == "function_definition"
            && let Some(name) = node.child_by_field_name("name")
            && src[name.byte_range()] == current.name
            && found.replace((node, name)).is_some()
        {
            return None;
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    let (function, name) = found?;
    if lang::symbol_body_hash(function, src, &current.name, Some(name)) != current.body_hash {
        return None;
    }
    let body = function.child_by_field_name("body")?;
    if !locus.signature.is_empty() && locus.signature != current.signature {
        // Python's block begins at the first statement. Leading comments
        // between ':' and that statement can leak into the indexed signature.
        let mut cursor = function.walk();
        let colon = function
            .children(&mut cursor)
            .find(|child| child.kind() == ":")?;
        let header = src[function.start_byte()..colon.end_byte()]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if header != locus.signature {
            return None;
        }
    }
    if locus.body_hash == current.body_hash {
        return Some(true);
    }
    // Scope-changing statements (even dead assignments or yields), async
    // generators and changed docstring position must remain observable.
    if function.child(0)?.kind() == "async" {
        return None;
    }
    let mut omitted = Vec::new();
    let mut cursor = body.walk();
    let mut first = true;
    for statement in body
        .named_children(&mut cursor)
        .filter(|n| n.kind() != "comment")
    {
        if inert_guard(statement, src) {
            omitted.push(statement.id());
            if omitted.len() > 16 {
                return None;
            }
        } else {
            if first && !omitted.is_empty() && statement.kind() == "expression_statement" {
                return None;
            }
            first = false;
        }
    }
    if omitted.is_empty() || first {
        return None;
    }
    Some(
        lang::body_hash_excluding(function, src, &current.name, Some(name), &omitted)
            == locus.body_hash,
    )
}

// Only a literal falsy guard without alternatives and a single pass or
// constant return. No expression evaluation or assumptions about names.
fn inert_guard(node: Node, src: &str) -> bool {
    if node.kind() != "if_statement" || node.child_by_field_name("alternative").is_some() {
        return false;
    }
    let Some(condition) = node.child_by_field_name("condition") else {
        return false;
    };
    if !matches!(condition.kind(), "false" | "none")
        && !(condition.kind() == "integer" && &src[condition.byte_range()] == "0")
    {
        return false;
    }
    let Some(block) = node.child_by_field_name("consequence") else {
        return false;
    };
    if block.named_child_count() != 1 {
        return false;
    }
    let Some(stmt) = block.named_child(0) else {
        return false;
    };
    match stmt.kind() {
        "pass_statement" => true,
        "return_statement" => {
            stmt.named_child_count() == 0
                || (stmt.named_child_count() == 1
                    && stmt
                        .named_child(0)
                        .is_some_and(|v| matches!(v.kind(), "none" | "true" | "false" | "integer")))
        }
        _ => false,
    }
}
