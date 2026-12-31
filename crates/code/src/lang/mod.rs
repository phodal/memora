//! Language family dispatch and shared tree-sitter helpers. `parse.rs` keeps
//! the public extract API; each family owns definition, call, import and
//! semantic-edge rules so new grammars do not grow a single match arm.
use crate::graph::Site;
use std::path::Path;
use tree_sitter::{Language, Node};

pub(crate) mod beam;
pub mod c;
mod clojure;
pub mod cobol;
pub mod cpp;
pub(crate) mod csharp;
pub(crate) mod cue;
mod dart;
mod fsharp;
pub mod go;
pub mod graphql;
mod groovy;
mod haskell;
pub mod java;
pub(crate) mod julia;
pub(crate) mod jvm;
pub mod kotlin;
mod lua;
mod objc;
mod ocaml;
mod perl;
mod php;
pub mod proto;
pub(crate) mod python;
pub(crate) mod qualified;
mod r;
mod ruby;
mod scala;
pub(crate) mod script_fields;
pub(crate) mod script_tests;
pub mod semantic;
pub(crate) mod shell;
pub mod sql;
mod swift;
mod walk;
pub(crate) mod zig;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Family {
    Rust,
    JavaScript,
    TypeScript,
    Python,
    Go,
    Java,
    Kotlin,
    C,
    Cpp,
    Sql,
    Cobol,
    GraphQl,
    Proto,
    CSharp,
    Php,
    Bash,
    Zsh,
    Ruby,
    Lua,
    Swift,
    Scala,
    Dart,
    Zig,
    Clojure,
    ClojureScript,
    R,
    Objc,
    Haskell,
    Cue,
    Elixir,
    Erlang,
    Ocaml,
    Perl,
    Julia,
    FSharp,
    Groovy,
}

impl Family {
    pub fn of(path: &Path) -> Option<Self> {
        if let Some(shell) = Self::shell(path) {
            return Some(shell);
        }
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match extension.as_str() {
            "rs" => Self::Rust,
            "js" | "jsx" | "cjs" | "mjs" => Self::JavaScript,
            "ts" | "mts" | "cts" | "tsx" => Self::TypeScript,
            "py" => Self::Python,
            "go" => Self::Go,
            "java" => Self::Java,
            "kt" | "kts" => Self::Kotlin,
            "c" | "h" => Self::C,
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" => Self::Cpp,
            "sql" | "ddl" | "dml" => Self::Sql,
            "cob" | "cbl" | "cpy" | "cobol" => Self::Cobol,
            "graphql" | "gql" => Self::GraphQl,
            "proto" => Self::Proto,
            "cs" => Self::CSharp,
            "php" => Self::Php,
            "rb" => Self::Ruby,
            "lua" => Self::Lua,
            "swift" => Self::Swift,
            "scala" | "sc" => Self::Scala,
            "dart" => Self::Dart,
            "zig" => Self::Zig,
            "clj" | "cljc" => Self::Clojure,
            "cljs" => Self::ClojureScript,
            "r" => Self::R,
            "m" => Self::Objc,
            "hs" => Self::Haskell,
            "cue" => Self::Cue,
            "ex" | "exs" => Self::Elixir,
            "erl" | "hrl" => Self::Erlang,
            "ml" | "mli" => Self::Ocaml,
            "pl" | "pm" => Self::Perl,
            "jl" => Self::Julia,
            "fs" | "fsi" | "fsx" => Self::FSharp,
            "groovy" => Self::Groovy,
            _ => return None,
        })
    }

    pub(crate) fn shell(path: &Path) -> Option<Self> {
        match path.file_name()?.to_str()? {
            ".bashrc" | ".bash_profile" | ".bash_login" | ".bash_logout" => {
                return Some(Self::Bash);
            }
            ".zshrc" | ".zshenv" | ".zprofile" | ".zlogin" | ".zlogout" => return Some(Self::Zsh),
            _ => {}
        }
        let extension = path.extension()?.to_str()?;
        if extension.eq_ignore_ascii_case("sh") || extension.eq_ignore_ascii_case("bash") {
            Some(Self::Bash)
        } else if extension.eq_ignore_ascii_case("zsh") {
            Some(Self::Zsh)
        } else {
            None
        }
    }

    pub fn id(self) -> u8 {
        match self {
            Self::Rust => 1,
            Self::Python => 2,
            Self::JavaScript | Self::TypeScript => 3,
            Self::Go => 4,
            Self::Java => 5,
            Self::Kotlin => 6,
            Self::C => 7,
            Self::Cpp => 8,
            Self::Sql => 9,
            Self::Cobol => 10,
            Self::GraphQl => 11,
            Self::Proto => 12,
            Self::CSharp => 13,
            Self::Php => 14,
            Self::Bash | Self::Zsh => 15,
            Self::Ruby => 16,
            Self::Lua => 17,
            Self::Swift => 18,
            Self::Scala => 19,
            Self::Dart => 20,
            Self::Zig => 21,
            Self::Clojure => 22,
            Self::ClojureScript => 23,
            Self::R => 24,
            Self::Objc => 30,
            Self::Haskell => 28,
            Self::Cue => 25,
            Self::Elixir => 26,
            Self::Erlang => 27,
            Self::Ocaml => 29,
            Self::Perl => 31,
            Self::Julia => 32,
            Self::FSharp => 33,
            Self::Groovy => 34,
        }
    }

    pub fn legacy(self) -> bool {
        matches!(
            self,
            Self::Rust | Self::JavaScript | Self::TypeScript | Self::Python
        )
    }
}

pub fn grammar(path: &Path) -> Option<Language> {
    Some(match Family::of(path)? {
        Family::Rust => tree_sitter_rust::LANGUAGE.into(),
        Family::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
        Family::TypeScript
            if path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tsx")) =>
        {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        }
        Family::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        Family::Python => tree_sitter_python::LANGUAGE.into(),
        Family::Go => tree_sitter_go::LANGUAGE.into(),
        Family::Java => tree_sitter_java::LANGUAGE.into(),
        Family::Kotlin => tree_sitter_kotlin_ng::LANGUAGE.into(),
        Family::C => tree_sitter_c::LANGUAGE.into(),
        Family::Cpp => tree_sitter_cpp::LANGUAGE.into(),
        Family::Sql => tree_sitter_sequel::LANGUAGE.into(),
        Family::Cobol => arborium_cobol::language().into(),
        Family::GraphQl => tree_sitter_graphql::LANGUAGE.into(),
        Family::Proto => tree_sitter_proto::LANGUAGE.into(),
        Family::CSharp => tree_sitter_c_sharp::LANGUAGE.into(),
        Family::Php => tree_sitter_php::LANGUAGE_PHP.into(),
        Family::Bash => tree_sitter_bash::LANGUAGE.into(),
        Family::Zsh => tree_sitter_zsh::LANGUAGE.into(),
        Family::Ruby => tree_sitter_ruby::LANGUAGE.into(),
        Family::Lua => tree_sitter_lua::LANGUAGE.into(),
        Family::Swift => tree_sitter_swift::LANGUAGE.into(),
        Family::Scala => tree_sitter_scala::LANGUAGE.into(),
        Family::Dart => tree_sitter_dart::LANGUAGE.into(),
        Family::Zig => tree_sitter_zig::LANGUAGE.into(),
        Family::Clojure | Family::ClojureScript => tree_sitter_clojure::LANGUAGE.into(),
        Family::R => tree_sitter_r::LANGUAGE.into(),
        Family::Objc => tree_sitter_objc::LANGUAGE.into(),
        Family::Haskell => tree_sitter_haskell::LANGUAGE.into(),
        Family::Cue => return None,
        Family::Elixir => tree_sitter_elixir::LANGUAGE.into(),
        Family::Erlang => tree_sitter_erlang::LANGUAGE.into(),
        Family::Ocaml
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("mli")) =>
        {
            tree_sitter_ocaml::LANGUAGE_OCAML_INTERFACE.into()
        }
        Family::Ocaml => tree_sitter_ocaml::LANGUAGE_OCAML.into(),
        Family::Perl => ts_parser_perl::LANGUAGE.into(),
        Family::Julia => tree_sitter_julia::LANGUAGE.into(),
        Family::FSharp
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("fsi")) =>
        {
            tree_sitter_fsharp::LANGUAGE_SIGNATURE.into()
        }
        Family::FSharp => tree_sitter_fsharp::LANGUAGE_FSHARP.into(),
        Family::Groovy => dekobon_tree_sitter_groovy::LANGUAGE.into(),
    })
}

/// Pair the indexer's grammar with its bundled syntax query. Derived languages
/// extend the base query so ordinary JS in a TS file is highlighted too.
pub fn highlight_rules(path: &Path) -> Option<(Language, String)> {
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
    {
        return Some((
            tree_sitter_yaml::LANGUAGE.into(),
            tree_sitter_yaml::HIGHLIGHTS_QUERY.into(),
        ));
    }
    let language = grammar(path)?;
    let query = match Family::of(path)? {
        Family::Rust => tree_sitter_rust::HIGHLIGHTS_QUERY,
        Family::Python => tree_sitter_python::HIGHLIGHTS_QUERY,
        Family::Go => tree_sitter_go::HIGHLIGHTS_QUERY,
        Family::Java => tree_sitter_java::HIGHLIGHTS_QUERY,
        Family::C => tree_sitter_c::HIGHLIGHT_QUERY,
        Family::Cpp => {
            return Some((
                language,
                [
                    tree_sitter_c::HIGHLIGHT_QUERY,
                    tree_sitter_cpp::HIGHLIGHT_QUERY,
                ]
                .join("\n"),
            ));
        }
        Family::CSharp => tree_sitter_c_sharp::HIGHLIGHTS_QUERY,
        Family::JavaScript | Family::TypeScript => {
            let mut parts = vec![tree_sitter_javascript::HIGHLIGHT_QUERY];
            if matches!(Family::of(path), Some(Family::TypeScript)) {
                parts.push(tree_sitter_typescript::HIGHLIGHTS_QUERY);
            }
            if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("jsx") || e.eq_ignore_ascii_case("tsx"))
            {
                parts.push(tree_sitter_javascript::JSX_HIGHLIGHT_QUERY);
            }
            return Some((language, parts.join("\n")));
        }
        Family::Bash => tree_sitter_bash::HIGHLIGHT_QUERY,
        Family::Ruby => tree_sitter_ruby::HIGHLIGHTS_QUERY,
        Family::Lua => tree_sitter_lua::HIGHLIGHTS_QUERY,
        Family::Swift => tree_sitter_swift::HIGHLIGHTS_QUERY,
        Family::Php => tree_sitter_php::HIGHLIGHTS_QUERY,
        Family::Sql => tree_sitter_sequel::HIGHLIGHTS_QUERY,
        Family::Scala => tree_sitter_scala::HIGHLIGHTS_QUERY,
        Family::Zig => tree_sitter_zig::HIGHLIGHTS_QUERY,
        Family::Proto => tree_sitter_proto::HIGHLIGHTS_QUERY,
        _ => return None,
    };
    Some((language, query.into()))
}

pub fn text<'a>(node: Node, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}

pub fn field<'a>(node: Node, key: &str, src: &'a str) -> Option<&'a str> {
    node.child_by_field_name(key).map(|n| text(n, src))
}

pub fn ident_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 180
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '-'))
}

fn apostrophe_ident_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 180
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '\''))
}

pub fn simple_receiver(receiver: &str, sep: &str) -> bool {
    receiver.split(sep).all(ident_ok)
}

pub fn site(name: &str, receiver: &str, line: usize, col: usize) -> Option<Site> {
    if name.len() > 180 || receiver.len() > 180 || name.is_empty() {
        return None;
    }
    Some(Site {
        inference: None,
        inferred_type: None,
        returned: false,
        name: name.into(),
        receiver: receiver.into(),
        line,
        col,
    })
}

pub fn line(node: Node) -> usize {
    node.start_position().row + 1
}

pub fn col(node: Node) -> usize {
    node.start_position().column + 1
}

/// Walk pointer, reference, generic and qualified type nodes down to a name.
pub fn type_name(mut node: Node, src: &str) -> Option<String> {
    for _ in 0..12 {
        match node.kind() {
            "pointer_type" | "reference_type" | "array_type" | "slice_type" | "channel_type"
            | "parenthesized_type" | "nullable_type" | "optional_type" | "generic_type"
            | "parameterized_type" | "user_type" | "type_arguments" => {
                node = node
                    .child_by_field_name("type")
                    .or_else(|| node.child_by_field_name("name"))
                    .or_else(|| node.named_child(0))?;
            }
            "scoped_type_identifier"
            | "scoped_identifier"
            | "qualified_identifier"
            | "qualified_type"
            | "dotted_identifier" => {
                let raw = text(node, src);
                let name = raw.rsplit([':', '.']).find(|p| !p.is_empty())?;
                return ident_ok(name).then(|| name.to_owned());
            }
            "type_identifier"
            | "identifier"
            | "simple_identifier"
            | "field_identifier"
            | "primitive_type"
            | "predefined_type"
            | "integral_type"
            | "floating_point_type" => {
                let name = text(node, src);
                return ident_ok(name).then(|| name.to_owned());
            }
            _ => {
                if let Some(child) = node.child_by_field_name("name") {
                    node = child;
                    continue;
                }
                let name = text(node, src);
                if ident_ok(name) {
                    return Some(name.to_owned());
                }
                node = node.named_child(0)?;
            }
        }
    }
    None
}

pub fn primitive(name: &str) -> bool {
    matches!(
        name,
        "bool"
            | "boolean"
            | "byte"
            | "char"
            | "double"
            | "float"
            | "int"
            | "long"
            | "short"
            | "void"
            | "string"
            | "str"
            | "String"
            | "number"
            | "any"
            | "unknown"
            | "never"
            | "object"
            | "undefined"
            | "null"
            | "None"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "f32"
            | "f64"
            | "usize"
            | "int8"
            | "int16"
            | "int32"
            | "int64"
            | "uint"
            | "uint8"
            | "uint16"
            | "uint32"
            | "uint64"
            | "uintptr"
            | "float32"
            | "float64"
            | "complex64"
            | "complex128"
            | "rune"
            | "error"
            | "Self"
            | "self"
            | "this"
            | "auto"
            | "size_t"
            | "ssize_t"
            | "int8_t"
            | "int16_t"
            | "int32_t"
            | "int64_t"
            | "uint8_t"
            | "uint16_t"
            | "uint32_t"
            | "uint64_t"
            | "Unit"
            | "Any"
            | "Nothing"
    )
}

pub fn docs_before<'a>(node: Node, src: &'a str) -> &'a str {
    let mut start = node;
    while let Some(prev) = start.prev_named_sibling() {
        if !matches!(
            prev.kind(),
            "comment" | "line_comment" | "block_comment" | "multiline_comment"
        ) || prev.end_position().row + 1 < start.start_position().row
        {
            break;
        }
        start = prev;
    }
    src[start.start_byte()..node.start_byte()].trim()
}

pub const BODY_HASH_PREFIX: &str = "ast1:";

pub fn fingerprint(node: Node, name_node: Node, src: &str, name: &str) -> (String, String) {
    let signature = declaration(node, src);
    (
        signature,
        symbol_body_hash(node, src, name, Some(name_node)),
    )
}

/// Pre-PR `main` raw-text digest for languages extracted through `walk`.
pub fn legacy_fingerprint(node: Node, name_node: Node, src: &str, name: &str) -> String {
    legacy_raw_body_hash(node, src, name, Some(name_node))
}

/// Hash a symbol body after dropping comments and insignificant whitespace.
/// String and character literals keep their original contents so a real body
/// edit still changes the digest. The declaration name and recursive call
/// targets are masked so a rename with the same body stays comparable.
/// Block nodes emit structural markers so Python indentation changes alter
/// the digest. The `ast1:` prefix versions this format against legacy raw-text
/// hashes stored in older databases.
pub fn symbol_body_hash(node: Node, src: &str, name: &str, name_node: Option<Node>) -> String {
    body_hash_excluding(node, src, name, name_node, &[])
}

/// Drift can retry the same digest without narrowly proven inert syntax.
/// Keep stored fingerprints and index cache keys unchanged.
pub(crate) fn body_hash_excluding(
    node: Node,
    src: &str,
    name: &str,
    name_node: Option<Node>,
    omitted: &[usize],
) -> String {
    let mut tokens = Vec::new();
    collect_body_tokens(node, src, name, name_node, None, &mut tokens, omitted);
    format!(
        "{BODY_HASH_PREFIX}{}",
        blake3::hash(tokens.join(" ").as_bytes()).to_hex()
    )
}

/// Pre-`ast1` raw-text body hash used by databases written before the
/// normalized AST digest. Drift detection recomputes this when a stored
/// anchor lacks the new prefix.
pub fn legacy_raw_body_hash(node: Node, src: &str, name: &str, name_node: Option<Node>) -> String {
    let start = node.start_byte();
    let mut ranges = Vec::new();
    if let Some(declared) = name_node
        && text(declared, src) == name
    {
        ranges.push((declared.start_byte(), declared.end_byte()));
    }
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if let Some(target) = call_target_ident(current)
            && text(target, src) == name
        {
            ranges.push((target.start_byte(), target.end_byte()));
        }
        let mut cursor = current.walk();
        for child in current.children(&mut cursor) {
            stack.push(child);
        }
    }
    ranges.sort_unstable();
    ranges.dedup();
    let mut masked = text(node, src).to_owned();
    for (from, to) in ranges.into_iter().rev() {
        let rel_from = from.saturating_sub(start);
        let rel_to = to.saturating_sub(start);
        if rel_to <= masked.len() && masked.get(rel_from..rel_to) == Some(name) {
            masked.replace_range(rel_from..rel_to, "\u{1e}");
        }
    }
    blake3::hash(masked.as_bytes()).to_hex().to_string()
}

pub fn is_versioned_body_hash(hash: &str) -> bool {
    hash.starts_with(BODY_HASH_PREFIX)
}

pub(crate) fn is_comment_kind(kind: &str) -> bool {
    matches!(
        kind,
        "comment"
            | "line_comment"
            | "block_comment"
            | "multiline_comment"
            | "doc_comment"
            | "hash_comment"
            | "shebang"
    )
}

pub(crate) fn is_literal_kind(kind: &str) -> bool {
    kind.contains("string")
        || kind.contains("char_literal")
        || matches!(
            kind,
            "interpreted_string_literal"
                | "raw_string_literal"
                | "rune_literal"
                | "char"
                | "character"
        )
}

fn is_block_kind(kind: &str) -> bool {
    matches!(
        kind,
        "block"
            | "suite"
            | "compound_statement"
            | "statement_block"
            | "declaration_list"
            | "class_body"
            | "enum_body"
            | "interface_body"
            | "function_body"
            | "block_statement"
    )
}

fn collect_body_tokens(
    node: Node,
    src: &str,
    name: &str,
    name_node: Option<Node>,
    mask_target: Option<Node>,
    out: &mut Vec<String>,
    omitted: &[usize],
) {
    if is_comment_kind(node.kind()) || omitted.contains(&node.id()) {
        return;
    }
    if is_literal_kind(node.kind()) {
        let text = text(node, src);
        if !text.is_empty() {
            out.push(text.to_owned());
        }
        return;
    }
    if node.child_count() == 0 {
        let token = text(node, src);
        if token.is_empty() {
            return;
        }
        let mask_decl =
            name_node.is_some_and(|declared| declared.id() == node.id()) && token == name;
        let mask_call = mask_target.is_some_and(|target| target.id() == node.id()) && token == name;
        if mask_decl || mask_call {
            out.push("\u{1e}".into());
        } else {
            out.push(token.to_owned());
        }
        return;
    }
    let next_mask = if let Some(target) = call_target_ident(node)
        && text(target, src) == name
    {
        Some(target)
    } else {
        mask_target
    };
    let block = is_block_kind(node.kind());
    if block {
        out.push("{".into());
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_body_tokens(child, src, name, name_node, next_mask, out, omitted);
    }
    if block {
        out.push("}".into());
    }
}

pub(crate) fn call_target_ident(node: Node) -> Option<Node> {
    match node.kind() {
        "call" if node.child_by_field_name("method").is_some() => {
            node.child_by_field_name("method")
        }
        "call_expression" | "call" => {
            let mut function = node
                .child_by_field_name("function")
                .or_else(|| node.named_child(0))?;
            while matches!(
                function.kind(),
                "parenthesized_expression" | "generic_function" | "instantiation_expression"
            ) {
                function = function
                    .child_by_field_name("function")
                    .or_else(|| function.named_child(0))?;
            }
            match function.kind() {
                "identifier" | "type_identifier" | "simple_identifier" | "field_identifier" => {
                    Some(function)
                }
                "selector_expression" | "field_expression" | "field_access" => function
                    .child_by_field_name("field")
                    .or_else(|| function.child_by_field_name("member")),
                "member_expression" => function.child_by_field_name("property"),
                "navigation_expression" => {
                    function.named_child(function.named_child_count().saturating_sub(1))
                }
                "qualified_identifier" | "scoped_identifier" => {
                    function.child_by_field_name("name").or_else(|| {
                        function.named_child(function.named_child_count().saturating_sub(1))
                    })
                }
                _ => None,
            }
        }
        "method_invocation" => node.child_by_field_name("name"),
        "function_call" => {
            let function = node.child_by_field_name("name")?;
            match function.kind() {
                "identifier" => Some(function),
                "dot_index_expression" => function.child_by_field_name("field"),
                "method_index_expression" => function.child_by_field_name("method"),
                _ => None,
            }
        }
        _ => None,
    }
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
    if node.kind() == "method_definition" {
        let mut cursor = node.walk();
        return node
            .named_children(&mut cursor)
            .find(|child| child.kind() == "compound_statement");
    }
    zig::container_body(node)
}

pub fn declaration(node: Node, src: &str) -> String {
    let raw = text(node, src);
    let header = if let Some(body) = body_node(node) {
        src[node.start_byte()..body.start_byte()].trim()
    } else {
        raw.trim().trim_end_matches(';').trim()
    };
    header.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn declarator_name<'a>(node: Node<'a>, src: &'a str) -> Option<(Node<'a>, &'a str)> {
    let mut current = node;
    for _ in 0..8 {
        match current.kind() {
            "identifier" | "field_identifier" | "type_identifier" | "simple_identifier" => {
                return Some((current, text(current, src)));
            }
            "qualified_identifier" | "scoped_identifier" | "destructor_name" => {
                if let Some(name) = current.child_by_field_name("name") {
                    current = name;
                    continue;
                }
                current = current.named_child(current.named_child_count().saturating_sub(1))?;
            }
            _ => {
                current = current
                    .child_by_field_name("declarator")
                    .or_else(|| current.child_by_field_name("name"))
                    .or_else(|| current.named_child(0))?;
            }
        }
    }
    None
}

pub fn extract_new(
    family: Family,
    root: Node,
    src: &str,
    mode: crate::parse::ExtractMode,
) -> (Vec<crate::parse::Symbol>, Vec<crate::imports::Import>) {
    match family {
        Family::Go => go::extract(root, src, mode),
        Family::Java => java::extract(root, src, mode),
        Family::Kotlin => kotlin::extract(root, src, mode),
        Family::C => c::extract(root, src, mode),
        Family::Cpp => cpp::extract(root, src, mode),
        Family::Sql => sql::extract(root, src, mode),
        Family::Cobol => cobol::extract(root, src, mode),
        Family::GraphQl => graphql::extract(root, src, mode),
        Family::Proto => proto::extract(root, src, mode),
        Family::CSharp => csharp::extract(root, src, mode),
        Family::Php => php::extract(root, src, mode),
        Family::Bash | Family::Zsh => shell::extract(family, root, src, mode),
        Family::Ruby => ruby::extract(root, src, mode),
        Family::Lua => lua::extract(root, src, mode),
        Family::Swift => swift::extract(root, src, mode),
        Family::Scala => scala::extract(root, src, mode),
        Family::Dart => dart::extract(root, src, mode),
        Family::Zig => zig::extract(root, src, mode),
        Family::Clojure | Family::ClojureScript => clojure::extract(family, root, src, mode),
        Family::R => r::extract(root, src, mode),
        Family::Objc => objc::extract(root, src, mode),
        Family::Haskell => haskell::extract(root, src, mode),
        Family::Elixir => beam::elixir::extract(root, src, mode),
        Family::Erlang => beam::erlang::extract(root, src, mode),
        Family::Ocaml => ocaml::extract(root, src, mode),
        Family::Perl => perl::extract(root, src, mode),
        Family::Julia => julia::extract(root, src, mode),
        Family::FSharp => fsharp::extract(root, src, mode),
        Family::Groovy => groovy::extract(root, src, mode),
        _ => (Vec::new(), Vec::new()),
    }
}
