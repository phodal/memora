mod http;
mod types;
use crate::graph::Site;
use anyhow::{Context, Result};
use std::{collections::BTreeSet, path::Path};
use tree_sitter::{Language, Node, Parser};

pub fn grammar(path: &Path) -> Option<Language> {
    crate::lang::grammar(path)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Symbol {
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub chunks: Vec<crate::chunk::Chunk>,
    pub is_test: bool,
    pub http: http::Http,
    pub calls: BTreeSet<Site>,
    /// First declaration line, used by semantic diff. Absent on legacy blobs.
    #[serde(default)]
    pub signature: String,
    /// Hash of the definition with the declared name masked, so a rename keeps
    /// the same body identity. Absent on legacy blobs.
    #[serde(default)]
    pub body_hash: String,
    /// Type uses and identifier reads inside the definition.
    #[serde(default)]
    pub refs: Vec<RefSite>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct RefSite {
    pub name: String,
    pub kind: String,
    pub line: usize,
}

fn text<'a>(node: Node, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}
fn definition(node: Node) -> Option<&'static str> {
    Some(match node.kind() {
        "function_item"
        | "function_signature_item"
        | "function_definition"
        | "function_declaration"
        | "generator_function_declaration"
        | "method_definition"
        | "method_signature" => "function",
        "variable_declarator"
            if matches!(
                node.child_by_field_name("value")?.kind(),
                "arrow_function" | "function_expression"
            ) =>
        {
            "function"
        }
        "struct_item" | "class_definition" | "class_declaration" | "abstract_class_declaration" => {
            "type"
        }
        "trait_item" | "interface_declaration" => "interface",
        "enum_item" | "enum_declaration" => "enum",
        "type_item" | "type_alias_declaration" => "alias",
        "macro_definition" => "macro",
        "const_item" | "static_item" => "constant",
        _ => return None,
    })
}
fn called(
    node: Node,
    src: &str,
    types: &types::Types,
    server: &http::Server,
    owner: &str,
) -> Option<Site> {
    let mut function = match node.kind() {
        "call_expression"
        | "call"
        | "function_call"
        | "function_call_expression"
        | "method_invocation"
        | "invocation"
        | "invocation_expression"
        | "command" => node
            .child_by_field_name("function")
            .or_else(|| node.child_by_field_name("name"))
            .or_else(|| node.child_by_field_name("method"))
            .or_else(|| callee_child(node))?,
        "list_lit" if clojure_call(node, src) => clojure_callee(node)?,
        "selector" if dart_call(node) => node.prev_named_sibling()?,
        "macro_invocation" => node.child_by_field_name("macro")?,
        "new_expression" => node.child_by_field_name("constructor")?,
        _ => return None,
    };
    while function.kind() == "generic_function" {
        function = function.child_by_field_name("function")?;
    }
    let mut inference = None;
    let (name, receiver) = match function.kind() {
        "identifier"
        | "type_identifier"
        | "property_identifier"
        | "field_identifier"
        | "simple_identifier"
        | "constant"
        | "name"
        | "command_name"
        | "atom"
        | "sym_lit" => (function, ""),
        kind => {
            let (method, object) = match kind {
                "field_expression" => ("field", "value"),
                "member_expression" => ("property", "object"),
                "scoped_identifier" => ("name", "path"),
                "attribute" => ("attribute", "object"),
                _ => return None,
            };
            let receiver = text(function.child_by_field_name(object)?, src);
            // Chained calls may contain literals or entire closures. Only
            // persist a receiver when the expression is a plain name.
            let separator = if kind == "attribute" { "." } else { "::" };
            let simple = receiver.split(separator).all(|part| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
            });
            let scope = if simple && (kind != "field_expression" || receiver == "self") {
                receiver
            } else {
                "*"
            };
            (function.child_by_field_name(method)?, scope)
        }
    };
    let ident = text(name, src);
    if ident.len() > 180 || receiver.len() > 180 {
        return None;
    }
    if function.kind() == "field_expression" && receiver == "*" {
        inference = types.receiver(function.child_by_field_name("value")?, src, owner, server);
    }
    Some(Site {
        inference: inference.as_ref().map(|i| i.1.to_owned()),
        name: ident.into(),
        receiver: inference.map_or_else(|| receiver.into(), |i| i.0),
        line: name.start_position().row + 1,
    })
}
pub fn extract_with(
    language: Language,
    src: &str,
    extended: bool,
) -> Result<(Vec<Symbol>, Vec<crate::imports::Import>)> {
    let mut parser = Parser::new();
    parser.set_language(&language)?;
    let tree = parser.parse(src, None).context("incomplete code parse")?;
    let server = http::Server::collect(tree.root_node(), src);
    let types = types::Types::collect(tree.root_node(), src);
    let mut symbols: Vec<Symbol> = vec![];
    // An explicit stack also handles very deeply nested generated expressions.
    let mut stack = vec![(tree.root_node(), String::new(), None::<usize>)];
    while let Some((node, mut owner, mut parent)) = stack.pop() {
        if let Some(i) = parent
            && let Some(call) = called(node, src, &types, &server, &symbols[i].qualified)
            && symbols[i].calls.len() < 1024
        {
            let symbol = &mut symbols[i];
            if node.kind() == "macro_invocation"
                && call.name == "json"
                && let Some(value) = http::json_value(node, src, &types, &symbol.qualified)
            {
                server.record(&mut symbol.http, node, src, &symbol.qualified, &value);
                symbol.calls.insert(value);
            }
            server.record(&mut symbol.http, node, src, &symbol.qualified, &call);
            symbol.calls.insert(call);
        }
        if let Some(i) = parent
            && symbols[i].refs.len() < 256
            && let Some(site) = reference(node, src, &symbols[i].name)
        {
            symbols[i].refs.push(site);
        }
        if node.kind() == "impl_item"
            && let Some(ty) = node.child_by_field_name("type")
        {
            owner = text(ty, src).to_owned();
        }
        if let Some(kind) = definition(node).or_else(|| {
            extended
                .then(|| generic_definition(node))
                .flatten()
                .filter(|_| node.kind() != "list_lit" || clojure_def(node, src))
                .filter(|_| node.kind() != "call" || elixir_def(node, src))
                .filter(|_| node.kind() != "binary_operator" || r_function(node, src))
        }) && let Some(id) = if extended {
            name_node(node)
        } else {
            node.child_by_field_name("name")
        } {
            let name = text(id, src)
                .trim()
                .trim_matches(|c| c == '"' || c == '\'' || c == ':');
            if name.is_empty()
                || name.len() > 180
                || !name.chars().any(|c| c.is_alphanumeric() || c == '_')
            {
                continue;
            }
            owner = if owner.is_empty() {
                name.into()
            } else {
                format!("{owner}::{name}")
            };
            if owner.len() > 512 {
                continue;
            }
            parent = Some(symbols.len());
            let mut start = node;
            while let Some(prev) = start.prev_named_sibling() {
                if !matches!(prev.kind(), "comment" | "line_comment" | "block_comment")
                    || prev.end_position().row + 1 < start.start_position().row
                {
                    break;
                }
                start = prev;
            }
            let docs = src[start.start_byte()..node.start_byte()].trim();
            let mut attr = node.prev_named_sibling();
            let mut is_test = name.starts_with("test_") || name.ends_with("_test");
            while let Some(a) = attr.filter(|a| a.kind() == "attribute_item") {
                let label = text(a, src).split(['(', ']']).next().unwrap_or("");
                is_test |= label == "#[test" || label.ends_with("::test");
                attr = a.prev_named_sibling();
            }
            let (signature, body_hash) = fingerprint(node, id, src, name);
            symbols.push(Symbol {
                http: Default::default(),
                is_test,
                name: name.into(),
                qualified: owner.clone(),
                kind: kind.into(),
                start: node.start_position().row + 1,
                end: node.end_position().row + 1,
                chunks: crate::chunk::split(node, src, docs),
                calls: BTreeSet::new(),
                signature,
                body_hash,
                refs: Vec::new(),
            });
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push((child, owner.clone(), parent));
        }
    }
    if extended {
        attach_loose_calls(tree.root_node(), src, &types, &server, &mut symbols);
    }
    symbols.sort_by_key(|s| s.start);
    Ok((symbols, crate::imports::extract(tree.root_node(), src)))
}

fn attach_loose_calls(
    root: Node,
    src: &str,
    types: &types::Types,
    server: &http::Server,
    symbols: &mut [Symbol],
) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(call) = called(node, src, types, server, "") {
            let line = call.line;
            let owner = symbols
                .iter()
                .enumerate()
                .filter(|(_, symbol)| symbol.start <= line && line <= symbol.end)
                .max_by_key(|(_, symbol)| symbol.start)
                .or_else(|| {
                    symbols
                        .iter()
                        .enumerate()
                        .filter(|(_, symbol)| symbol.start <= line)
                        .max_by_key(|(_, symbol)| symbol.start)
                })
                .map(|(index, _)| index);
            if let Some(index) = owner {
                symbols[index].calls.insert(call);
            }
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
}

fn fingerprint(node: Node, name_node: Node, src: &str, name: &str) -> (String, String) {
    let raw = text(node, src);
    let signature = declaration(node, src);
    let start = node.start_byte();
    let rel = name_node.start_byte().saturating_sub(start);
    let mut masked = raw.to_owned();
    if rel + name.len() <= masked.len() && masked.get(rel..rel + name.len()) == Some(name) {
        masked.replace_range(rel..rel + name.len(), "_");
    }
    (
        signature,
        blake3::hash(masked.as_bytes()).to_hex().to_string(),
    )
}

fn dart_call(node: Node) -> bool {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .any(|child| child.kind() == "argument_part" || child.kind() == "arguments")
}

fn callee_child(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).find(|child| {
        matches!(
            child.kind(),
            "identifier"
                | "simple_identifier"
                | "command_name"
                | "atom"
                | "name"
                | "sym_lit"
                | "field_expression"
                | "member_expression"
        )
    })
}

fn clojure_call(node: Node, src: &str) -> bool {
    let Some(head) = node.named_child(0) else {
        return false;
    };
    let text = text(head, src);
    head.kind() == "sym_lit"
        && !matches!(text, "defn" | "defn-" | "def" | "defmacro" | "fn" | "let")
}

fn clojure_callee(node: Node) -> Option<Node> {
    node.named_child(0)
}

fn elixir_def(node: Node, src: &str) -> bool {
    node.named_child(0)
        .map(|n| text(n, src))
        .is_some_and(|head| matches!(head, "def" | "defp" | "defmodule" | "defmacro"))
}

fn r_function(node: Node, src: &str) -> bool {
    text(node, src).contains("function")
}

fn reference(node: Node, src: &str, owner: &str) -> Option<RefSite> {
    let kind = node.kind();
    let type_use = kind.contains("type_identifier")
        || kind == "type"
        || kind == "generic_type"
        || kind == "scoped_type_identifier";
    let data = matches!(
        kind,
        "identifier" | "simple_identifier" | "variable" | "var" | "atom"
    );
    if !type_use && !data {
        return None;
    }
    let name = text(node, src).trim();
    if name.is_empty() || name.len() > 180 || name == owner {
        return None;
    }
    if !name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
    {
        return None;
    }
    Some(RefSite {
        name: name.into(),
        kind: if type_use { "USES_TYPE" } else { "DATA_FLOW" }.into(),
        line: node.start_position().row + 1,
    })
}

fn clojure_def(node: Node, src: &str) -> bool {
    node.named_child(0)
        .map(|n| text(n, src))
        .is_some_and(|head| matches!(head, "defn" | "defn-" | "def" | "defmacro"))
}

fn generic_definition(node: Node) -> Option<&'static str> {
    let kind = node.kind();
    Some(match kind {
        "function_declaration"
        | "function_definition"
        | "function_item"
        | "method_declaration"
        | "method_definition"
        | "method"
        | "constructor_declaration"
        | "procedure"
        | "subroutine"
        | "fun_decl"
        | "function"
        | "local_function"
        | "arrow_function" => "function",
        "class_declaration" | "class_definition" | "class" | "struct_item" | "struct_specifier"
        | "struct_declaration" | "record_declaration" | "object_declaration"
        | "type_declaration" | "message" | "service" => "type",
        "interface_declaration" | "trait_declaration" | "protocol_declaration" | "trait" => {
            "interface"
        }
        "enum_declaration" | "enum_item" | "enum" => "enum",
        "type_alias" | "type_alias_declaration" | "alias" => "alias",
        "const_declaration" | "constant" | "const_item" => "constant",
        "module" | "namespace_declaration" | "package_declaration" => "module",
        "block_mapping_pair" | "pair" | "attribute" | "field" | "variable_declaration" => {
            "constant"
        }
        "function_or_value_defn" | "let_binding" | "value_definition" | "call" => "function",
        "function_signature" | "binary_operator" => "function",
        "block" | "create_table" | "table" => "type",
        "list_lit" => "function",
        "assignment" => "function",
        _ if kind.ends_with("_definition") || kind.ends_with("_declaration") => "function",
        _ => return None,
    })
}

fn name_node(node: Node) -> Option<Node> {
    if node.kind() == "fun_decl" {
        let clause = node.child_by_field_name("clause").or_else(|| {
            let mut cursor = node.walk();
            node.named_children(&mut cursor)
                .find(|child| child.kind() == "function_clause")
        })?;
        let mut cursor = clause.walk();
        return clause
            .named_children(&mut cursor)
            .find(|child| child.kind() == "atom" || child.kind().contains("identifier"));
    }
    if node.kind() == "function_or_value_defn" {
        let mut cursor = node.walk();
        if let Some(left) = node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "function_declaration_left")
        {
            let mut inner = left.walk();
            return left
                .named_children(&mut inner)
                .find(|child| child.kind().contains("identifier"));
        }
    }
    if node.kind() == "call" {
        let mut cursor = node.walk();
        let mut children = node.named_children(&mut cursor);
        let head = children.next()?;
        let head_kind = head.kind();
        if head_kind != "identifier" {
            return None;
        }
        let mut found = None;
        let mut stack: Vec<_> = children.collect();
        stack.reverse();
        while let Some(current) = stack.pop() {
            if current.kind() == "identifier" || current.kind() == "alias" {
                found = Some(current);
                break;
            }
            let mut cursor = current.walk();
            let mut nested: Vec<_> = current.named_children(&mut cursor).collect();
            nested.reverse();
            stack.extend(nested);
        }
        return found;
    }
    if node.kind() == "assignment" || node.kind() == "binary_operator" {
        let left = node
            .child_by_field_name("left")
            .or_else(|| node.named_child(0))?;
        if left.kind() == "identifier" {
            return Some(left);
        }
        let mut cursor = left.walk();
        return left
            .named_children(&mut cursor)
            .find(|child| child.kind() == "identifier");
    }
    if node.kind() == "block" {
        let mut cursor = node.walk();
        return node
            .named_children(&mut cursor)
            .find(|child| {
                matches!(child.kind(), "string_lit" | "identifier") && child.kind() != "body"
            })
            .and_then(|first| {
                if first.kind() == "identifier" {
                    let mut cursor = node.walk();
                    node.named_children(&mut cursor)
                        .find(|child| child.kind() == "string_lit")
                        .or(Some(first))
                } else {
                    Some(first)
                }
            });
    }
    if node.kind() == "message" {
        let mut cursor = node.walk();
        return node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "message_name" || child.kind() == "identifier");
    }
    if node.kind() == "create_table" {
        let mut stack = vec![node];
        while let Some(current) = stack.pop() {
            if current.kind() == "object_reference" {
                let mut inner = current.walk();
                return current
                    .named_children(&mut inner)
                    .find(|child| child.kind() == "identifier")
                    .or(Some(current));
            }
            let mut cursor = current.walk();
            for child in current.named_children(&mut cursor) {
                stack.push(child);
            }
        }
    }
    if node.kind() == "list_lit" {
        let mut cursor = node.walk();
        let mut children = node.named_children(&mut cursor);
        let head = children.next()?;
        let head_text_kind = head.kind();
        if head_text_kind != "sym_lit" {
            return None;
        }
        let mut inner = head.walk();
        let sym = head.named_children(&mut inner).next().unwrap_or(head);
        // Caller checks the node text later; keep only defn/def forms.
        let _ = sym;
        return children.next();
    }
    if matches!(
        node.kind(),
        "field"
            | "assignment"
            | "let_binding"
            | "value_definition"
            | "function_or_value_defn"
            | "fun_decl"
            | "block"
            | "message"
            | "create_table"
            | "table_definition"
    ) {
        if let Some(label) = node
            .child_by_field_name("label")
            .or_else(|| node.child_by_field_name("left"))
            .or_else(|| node.child_by_field_name("pattern"))
            .or_else(|| node.child_by_field_name("name"))
            .or_else(|| node.child_by_field_name("function"))
        {
            return Some(label);
        }
        let mut cursor = node.walk();
        if let Some(found) = node.named_children(&mut cursor).find(|child| {
            matches!(
                child.kind(),
                "identifier" | "atom" | "label" | "string_lit" | "variable" | "value_name"
            ) || child.kind().contains("identifier")
        }) {
            return Some(found);
        }
    }
    if let Some(name) = node.child_by_field_name("name") {
        return Some(name);
    }
    if let Some(key) = node.child_by_field_name("key") {
        return Some(key);
    }
    if let Some(declarator) = node.child_by_field_name("declarator") {
        if let Some(name) = declarator.child_by_field_name("declarator") {
            return Some(name);
        }
        if declarator.kind().contains("identifier") {
            return Some(declarator);
        }
        let mut cursor = declarator.walk();
        for child in declarator.named_children(&mut cursor) {
            if child.kind().contains("identifier") {
                return Some(child);
            }
        }
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find(|child| child.kind().contains("identifier") || child.kind() == "constant")
}

fn body_node(node: Node) -> Option<Node> {
    if let Some(body) = node.child_by_field_name("body") {
        return Some(body);
    }
    if node.kind() == "variable_declarator"
        && let Some(value) = node.child_by_field_name("value")
    {
        return value.child_by_field_name("body");
    }
    None
}

fn declaration(node: Node, src: &str) -> String {
    let raw = text(node, src);
    let header = if let Some(body) = body_node(node) {
        src[node.start_byte()..body.start_byte()].trim()
    } else {
        raw.trim().trim_end_matches(';').trim()
    };
    header.split_whitespace().collect::<Vec<_>>().join(" ")
}
