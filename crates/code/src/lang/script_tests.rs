//! Test registrations owned by a statically identified JavaScript test
//! runner. Follow its callback parameter into direct subtest registrations.
//! Conditional, indirect and dynamically bound registrations remain unknown.
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Clone, Copy)]
enum Binding {
    Namespace,
    Function,
    Both,
}

fn text<'src>(node: Node, src: &'src str) -> &'src str {
    &src[node.byte_range()]
}

fn field<'tree>(node: Node<'tree>, name: &str, kind: &str) -> Option<Node<'tree>> {
    node.child_by_field_name(name).filter(|n| n.kind() == kind)
}

fn module_binding(module: &str, name: &str) -> Option<Binding> {
    match (module, name) {
        ("tap" | "node:test", "*") | ("tap", "default") => Some(Binding::Namespace),
        ("node:test", "default") => Some(Binding::Both),
        ("tap" | "node:test", "test") => Some(Binding::Function),
        _ => None,
    }
}

fn require_binding(node: Node, src: &str) -> Option<Binding> {
    let value = field(node, "value", "call_expression")?;
    if text(field(value, "function", "identifier")?, src) != "require" {
        return None;
    }
    let args = field(value, "arguments", "arguments")?;
    let mut cursor = args.walk();
    let mut args = args.named_children(&mut cursor).filter(|n| !n.is_extra());
    let module = args.next()?.filter_kind("string")?;
    if args.next().is_some() {
        return None;
    }
    module_binding(text(module, src).trim_matches(['\'', '"']), "default")
}

fn first_parameter<'tree>(callback: Node<'tree>) -> Option<Node<'tree>> {
    if let Some(param) = field(callback, "parameter", "identifier") {
        return Some(param);
    }
    let params = field(callback, "parameters", "formal_parameters")?;
    let mut cursor = params.walk();
    let param = params.named_children(&mut cursor).find(|n| !n.is_extra())?;
    param
        .filter_kind("identifier")
        .or_else(|| field(param, "pattern", "identifier"))
}

trait FilterKind<'tree> {
    fn filter_kind(self, kind: &str) -> Option<Node<'tree>>;
}

impl<'tree> FilterKind<'tree> for Node<'tree> {
    fn filter_kind(self, kind: &str) -> Option<Node<'tree>> {
        (self.kind() == kind).then_some(self)
    }
}

fn mutation_names<'src>(root: Node, src: &'src str) -> HashSet<&'src str> {
    let mut dirty = HashSet::new();
    let mut nodes = vec![root];
    while let Some(node) = nodes.pop() {
        let target = match node.kind() {
            "assignment_expression" | "augmented_assignment_expression" => {
                node.child_by_field_name("left")
            }
            "update_expression" => node.child_by_field_name("argument"),
            "for_in_statement" => node.child_by_field_name("left"),
            "function_declaration" | "generator_function_declaration" => {
                node.child_by_field_name("name")
            }
            "variable_declaration" => {
                // var may reassign a callback parameter even inside a block.
                for declaration in node.named_children(&mut node.walk()) {
                    if declaration.child_by_field_name("value").is_some()
                        && let Some(name) = declaration.child_by_field_name("name")
                    {
                        collect_targets(name, src, &mut dirty);
                    }
                }
                None
            }
            _ => None,
        };
        if let Some(target) = target {
            collect_targets(target, src, &mut dirty);
        }
        nodes.extend(
            node.named_children(&mut node.walk())
                .filter(|n| n.named_child_count() > 0),
        );
    }
    dirty
}

fn collect_targets<'src>(target: Node, src: &'src str, out: &mut HashSet<&'src str>) {
    let mut nodes = vec![target];
    while let Some(node) = nodes.pop() {
        match node.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                out.insert(text(node, src));
            }
            "member_expression" | "subscript_expression" => {
                nodes.extend(node.child_by_field_name("object"));
            }
            "assignment_pattern" => nodes.extend(node.child_by_field_name("left")),
            "pair_pattern" => nodes.extend(node.child_by_field_name("value")),
            _ => nodes.extend(node.named_children(&mut node.walk())),
        }
    }
}

fn registration<'tree>(
    statement: Node<'tree>,
    src: &str,
    binding: impl Fn(&str) -> Option<Binding>,
) -> Option<(Node<'tree>, Node<'tree>, Node<'tree>)> {
    let statement = statement.filter_kind("expression_statement")?;
    let mut call = statement.named_child(0)?;
    if call.kind() == "await_expression" {
        call = call.named_child(0)?;
    }
    let call = call.filter_kind("call_expression")?;
    let callee = call.child_by_field_name("function")?;
    match callee.kind() {
        "identifier"
            if matches!(
                binding(text(callee, src)),
                Some(Binding::Function | Binding::Both)
            ) => {}
        "member_expression"
            if text(field(callee, "property", "property_identifier")?, src) == "test"
                && matches!(
                    binding(text(field(callee, "object", "identifier")?, src)),
                    Some(Binding::Namespace | Binding::Both)
                ) => {}
        _ => return None,
    }
    let args = field(call, "arguments", "arguments")?;
    let mut cursor = args.walk();
    let mut args = args.named_children(&mut cursor).filter(|n| !n.is_extra());
    let title = args.next()?.filter_kind("string")?;
    let name = title.named_child(0)?.filter_kind("string_fragment")?;
    let title_text = text(name, src);
    if title.named_child_count() != 1
        || title_text.is_empty()
        || title_text.len() > 180
        || title_text.chars().any(char::is_control)
        || memora_storage::sensitive(title_text)
    {
        return None;
    }
    // Both APIs accept an optional options object before the callback.
    let mut callback = args.next()?;
    if callback.kind() == "object" {
        callback = args.next()?;
    }
    if args.next().is_some()
        || !matches!(callback.kind(), "arrow_function" | "function_expression")
        || callback.child_by_field_name("name").is_some()
    {
        return None;
    }
    Some((call, name, callback))
}

pub(crate) fn registrations<'tree>(
    root: Node<'tree>,
    src: &str,
    imports: &[crate::imports::Import],
) -> HashMap<usize, Node<'tree>> {
    let mut output = HashMap::new();
    let mut bindings = HashMap::new();
    let mut require_shadowed = false;
    for import in imports {
        require_shadowed |= import.local == "require";
        if let Some(binding) = module_binding(&import.module, &import.original) {
            bindings.insert(import.local.as_str(), binding);
        }
    }
    let mut required = Vec::new();
    for statement in root.named_children(&mut root.walk()) {
        match statement.kind() {
            "lexical_declaration" | "variable_declaration" => {
                for decl in statement.named_children(&mut statement.walk()) {
                    if let Some(name) = decl.child_by_field_name("name") {
                        let mut names = HashSet::new();
                        collect_targets(name, src, &mut names);
                        require_shadowed |= names.contains("require");
                        if name.kind() == "identifier"
                            && statement.child(0).is_some_and(|n| n.kind() == "const")
                            && let Some(binding) = require_binding(decl, src)
                        {
                            required.push((text(name, src), binding));
                        }
                    }
                }
            }
            "function_declaration" | "generator_function_declaration" | "class_declaration" => {
                require_shadowed |= field(statement, "name", "identifier")
                    .is_some_and(|n| text(n, src) == "require");
            }
            _ => {}
        }
    }
    if bindings.is_empty() && (required.is_empty() || require_shadowed) {
        return output;
    }
    let mutations = mutation_names(root, src);
    if !require_shadowed && !mutations.contains("require") {
        bindings.extend(required);
    }
    bindings.retain(|name, _| !mutations.contains(name));
    let mut candidates = vec![(root, None)];
    while let Some((scope, context)) = candidates.pop() {
        for statement in scope.named_children(&mut scope.walk()) {
            let resolve = |name: &str| match context {
                None => bindings.get(name).copied(),
                Some(param) if name == param => Some(Binding::Namespace),
                Some(_) => None,
            };
            let Some((call, name, callback)) = registration(statement, src, resolve) else {
                continue;
            };
            output.insert(call.id(), name);
            if let Some(param) = first_parameter(callback)
                && let Some(body) = field(callback, "body", "statement_block")
                && !mutation_names(body, src).contains(text(param, src))
            {
                candidates.push((body, Some(text(param, src))));
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::registrations;
    use crate::imports::Import;
    use tree_sitter::Parser;

    #[test]
    fn callback_mutation_is_scoped_to_its_own_binding() {
        let src = "import { test } from 'node:test';\ntest('a', t => { t.test('child', () => normalize()); });\ntest('b', t => { t = other; });\n";
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_javascript::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        let found = registrations(
            tree.root_node(),
            src,
            &[Import {
                local: "test".into(),
                original: "test".into(),
                module: "node:test".into(),
                line: 1,
            }],
        );
        let titles: Vec<_> = found.values().map(|node| &src[node.byte_range()]).collect();
        assert!(titles.contains(&"a"), "{titles:?}");
        assert!(titles.contains(&"child"), "{titles:?}");
        assert!(titles.contains(&"b"), "{titles:?}");
    }
}
