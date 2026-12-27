mod behavior;
mod value_flow;
pub(crate) use value_flow::{ValueFlow, function_boundary};
mod boundaries;
mod facts;
mod http;
mod rust_assertions;
mod rust_fields;
pub(crate) mod shadow;
mod types;
use crate::graph::Site;
use crate::lang::{self, Family, site};
use anyhow::{Context, Result};
use std::{cell::RefCell, collections::BTreeSet, path::Path};
use tree_sitter::{Language, Node, Parser};

thread_local! {
    static PARSER: RefCell<Parser> = RefCell::new(Parser::new());
}

pub fn grammar(path: &Path) -> Option<Language> {
    lang::grammar(path)
}

pub fn supports(path: &Path) -> bool {
    Family::of(path).is_some() || crate::resources::supports(path)
}

#[derive(Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Symbol {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub(crate) behavior: String,
    #[serde(default)]
    pub(crate) facts: Vec<facts::Fact>,
    #[serde(default)]
    pub(crate) flow: facts::Flow,
    pub name: String,
    pub qualified: String,
    pub kind: String,
    pub start: usize,
    pub end: usize,
    pub chunks: Vec<crate::chunk::Chunk>,
    pub is_test: bool,
    pub http: http::Http,
    pub calls: BTreeSet<Site>,
    /// Parameter, return, field and alias type references.
    #[serde(default)]
    pub types: BTreeSet<Site>,
    /// Types used by callable parameters.
    #[serde(default)]
    pub param_types: BTreeSet<Site>,
    /// Types returned by a callable.
    #[serde(default)]
    pub return_types: BTreeSet<Site>,
    /// Trait, interface, superclass or embedded-type implementations.
    #[serde(default)]
    pub implements: BTreeSet<Site>,
    /// Explicit superclass relations.
    #[serde(default)]
    pub extends: BTreeSet<Site>,
    /// Inheritance or embedding relations without an explicit interface.
    #[serde(default)]
    pub inherits: BTreeSet<Site>,
    /// Field reads that are not themselves call targets.
    #[serde(default)]
    pub fields: BTreeSet<Site>,
    /// Field writes detected on assignment left-hand sides.
    #[serde(default)]
    pub writes: BTreeSet<Site>,
    /// All field accesses, including reads and writes.
    #[serde(default)]
    pub accesses: BTreeSet<Site>,
    /// Constructor calls.
    #[serde(default)]
    pub constructs: BTreeSet<Site>,
    /// Calls explicitly awaited by the caller.
    #[serde(default)]
    pub async_calls: BTreeSet<Site>,
    /// Direct parameter-to-call argument forwarding.
    #[serde(default)]
    pub data_flows: BTreeSet<Site>,
    /// Literal HTTP or RPC operation requests detected by the local parser.
    #[serde(default)]
    pub http_calls: BTreeSet<Site>,
    /// Named event channels emitted by this symbol.
    #[serde(default)]
    pub emits: BTreeSet<Site>,
    /// Named event channels listened to by this symbol.
    #[serde(default)]
    pub listens_on: BTreeSet<Site>,
    /// Tool or MCP handlers registered by this symbol.
    #[serde(default)]
    pub handles_tool: BTreeSet<Site>,
    /// gRPC service boundaries declared by this symbol.
    #[serde(default)]
    pub handles_grpc: BTreeSet<Site>,
    /// GraphQL resolver or operation boundaries declared by this symbol.
    #[serde(default)]
    pub handles_graphql: BTreeSet<Site>,
    /// tRPC procedures declared by this symbol.
    #[serde(default)]
    pub handles_trpc: BTreeSet<Site>,
    /// Configuration keys or resources configured by this symbol.
    #[serde(default)]
    pub configures: BTreeSet<Site>,
    /// Named resources this symbol depends on.
    #[serde(default)]
    pub resource_depends_on: BTreeSet<Site>,
    /// Name-based test links collected at parse time. Call-based TESTS edges
    /// are added after the call graph is resolved.
    #[serde(default)]
    pub tests: BTreeSet<Site>,
    /// First declaration line, used by semantic diff. Absent on legacy blobs.
    #[serde(default)]
    pub signature: String,
    /// Length of the leading string statement after whitespace normalization.
    #[serde(default)]
    pub(crate) docstring_bytes: usize,
    /// Hash of the definition with the declared name and recursive call
    /// targets masked, so a rename keeps the same body identity. Absent on
    /// legacy blobs.
    #[serde(default)]
    pub body_hash: String,
    /// Pre-`ast1` raw-text digest computed from the exact extractor node.
    /// Drift uses this for databases written before the normalized hash.
    /// Cached payloads omit the field, so equality ignores it.
    #[serde(skip)]
    pub(crate) legacy_body_hash: LegacyBodyHash,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) similarity_sketch: Option<crate::similarity::Sketch>,
}

/// Transient legacy digest. Revision caches drop it, so two otherwise
/// identical symbols still compare equal after a cache round-trip.
#[derive(Clone, Debug, Default, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct LegacyBodyHash(pub(crate) String);

impl PartialEq for LegacyBodyHash {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

impl From<String> for LegacyBodyHash {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Semantic relation sites persisted for both working-tree and revision graphs.
/// Keeping this registry beside the extraction model prevents the two indexers
/// from silently drifting apart as relation families are added.
pub fn relation_sites(symbol: &Symbol) -> Vec<(&'static str, &BTreeSet<Site>)> {
    vec![
        ("USES_TYPE", &symbol.types),
        ("PARAM_TYPE", &symbol.param_types),
        ("RETURNS_TYPE", &symbol.return_types),
        ("IMPLEMENTS", &symbol.implements),
        ("EXTENDS", &symbol.extends),
        ("INHERITS", &symbol.inherits),
        ("READS_FIELD", &symbol.fields),
        ("WRITES_FIELD", &symbol.writes),
        ("ACCESSES", &symbol.accesses),
        ("CONSTRUCTS", &symbol.constructs),
        ("ASYNC_CALLS", &symbol.async_calls),
        ("DATA_FLOWS", &symbol.data_flows),
        ("HTTP_CALLS", &symbol.http_calls),
        ("EMITS", &symbol.emits),
        ("LISTENS_ON", &symbol.listens_on),
        ("HANDLES_TOOL", &symbol.handles_tool),
        ("HANDLES_GRPC", &symbol.handles_grpc),
        ("HANDLES_GRAPHQL", &symbol.handles_graphql),
        ("HANDLES_TRPC", &symbol.handles_trpc),
        ("CONFIGURES", &symbol.configures),
        ("RESOURCE_DEPENDS_ON", &symbol.resource_depends_on),
        ("TESTS", &symbol.tests),
    ]
}

fn text<'a>(node: Node, src: &'a str) -> &'a str {
    &src[node.byte_range()]
}

// Some declarations keep their public name outside the function node.
// Keep the assignment or registration as the source range so the name,
// callback and its statements are retrievable together.
fn indirect_definition<'t>(
    family: Family,
    node: Node<'t>,
    src: &str,
) -> Option<(&'static str, Node<'t>)> {
    if family == Family::Python && node.kind() == "assignment" {
        let left = node.child_by_field_name("left")?;
        let name = text(left, src);
        if node.parent()?.parent()?.kind() != "module" || left.kind() != "identifier" {
            return None;
        }
        if name.bytes().any(|b| b.is_ascii_uppercase())
            && !name.bytes().any(|b| b.is_ascii_lowercase())
        {
            return Some(("constant", left));
        }
        // A mixed-case module binding is an assignment, not a constant.
        return name
            .as_bytes()
            .windows(2)
            .any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
            .then_some(("variable", left));
    }
    if !lang::script_fields::supports(family) {
        return None;
    }
    let anonymous = |value: Node| {
        matches!(value.kind(), "function_expression" | "arrow_function")
            && value.child_by_field_name("name").is_none()
    };
    match node.kind() {
        "assignment_expression" if node.parent()?.parent()?.kind() == "program" => {
            let target = node.child_by_field_name("left")?;
            if target.kind() == "member_expression" && anonymous(node.child_by_field_name("right")?)
            {
                return Some(("function", target.child_by_field_name("property")?));
            }
        }
        "call_expression" => {
            let function = node.child_by_field_name("function")?;
            let args = node.child_by_field_name("arguments")?;
            let (kind, pos) = match text(function, src) {
                "it" | "test" | "specify" => ("test", 0),
                "defineGetter" | "defineSetter" => ("function", 1),
                _ => return None,
            };
            let title = args.named_child(pos)?;
            if title.kind() == "string"
                && title.named_child_count() == 1
                && anonymous(args.named_child(pos + 1)?)
            {
                let name = title.named_child(0)?;
                if name.kind() == "string_fragment"
                    && text(name, src).len() <= 180
                    && !memora_storage::sensitive(text(name, src))
                {
                    return Some((kind, name));
                }
            }
        }
        _ => {}
    }
    None
}

fn definition(node: Node, src: &str) -> Option<&'static str> {
    if node.kind() == "variable_declarator" {
        let value = node.child_by_field_name("value")?;
        if matches!(value.kind(), "arrow_function" | "function_expression") {
            return Some("function");
        }
        let raw = text(value, src);
        return (raw.contains("publicProcedure")
            || raw.contains("protectedProcedure")
            || raw.contains("router(")
            || raw.contains("gql`")
            || raw.contains("graphql`")
            || raw.contains("register_tool")
            || raw.contains("registerTool")
            || raw.contains("dependsOn")
            || raw.contains("depends_on")
            || raw.contains("MessagePattern")
            || raw.contains("GrpcMethod")
            || raw.contains("@tool"))
        .then_some("constant");
    }
    // A named callback or conditional function expression can own calls even
    // when its enclosing export is anonymous. Direct variable initializers
    // already have a symbol under the variable name.
    if node.kind() == "function_expression"
        && node
            .parent()
            .is_some_and(|p| p.kind() != "variable_declarator")
    {
        return Some("function");
    }
    Some(match node.kind() {
        "function_item"
        | "function_signature_item"
        | "function_definition"
        | "function_declaration"
        | "generator_function_declaration"
        | "method_definition"
        | "method_signature" => "function",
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
    inference_context: Option<&(types::Types, http::Server)>,
    owner: &str,
) -> Option<Site> {
    let mut function = match node.kind() {
        "call_expression" | "call" => node.child_by_field_name("function")?,
        "macro_invocation" => node.child_by_field_name("macro")?,
        "new_expression" => node.child_by_field_name("constructor")?,
        _ => return None,
    };
    while function.kind() == "generic_function" {
        function = function.child_by_field_name("function")?;
    }
    let mut inference = None;
    let (name, receiver) = match function.kind() {
        "identifier" | "type_identifier" => (function, ""),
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
            let scope = if simple { receiver } else { "*" };
            (function.child_by_field_name(method)?, scope)
        }
    };
    let ident = text(name, src);
    if ident.len() > 180 || receiver.len() > 180 {
        return None;
    }
    if matches!(
        function.kind(),
        "field_expression" | "member_expression" | "attribute"
    ) && receiver != "self"
        && receiver != "this"
        && receiver != "Self"
        && let Some((types, server)) = inference_context
    {
        let object = function
            .child_by_field_name("value")
            .or_else(|| function.child_by_field_name("object"));
        if let Some(object) = object {
            inference = types.receiver(object, src, owner, server);
        }
    }
    Some(Site {
        inference: inference.as_ref().map(|i| i.1.to_owned()).or_else(|| {
            (inference_context.is_none() && function.kind() == "scoped_identifier")
                .then(|| "syntactic_scope".into())
        }),
        inferred_type: inference.as_ref().map(|i| i.0.clone()),
        name: ident.into(),
        receiver: receiver.into(),
        line: name.start_position().row + 1,
        col: name.start_position().column + 1,
        returned: false,
    })
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ExtractMode {
    Index,
    Graph,
    Fast,
    Syntax,
}

impl ExtractMode {
    pub(crate) fn chunks(self) -> bool {
        self == Self::Index
    }

    pub(crate) fn relations(self) -> bool {
        self != Self::Syntax
    }

    pub(crate) fn deep(self) -> bool {
        matches!(self, Self::Graph | Self::Index)
    }

    pub(crate) fn call_kind(self, node: Node) -> &'static str {
        if self == Self::Fast {
            match node.kind() {
                "new_expression" | "object_creation_expression" | "instance_expression" => {
                    "CONSTRUCTS"
                }
                _ => "CALLS",
            }
        } else {
            call_relation(node)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Extracted {
    pub(crate) symbols: Vec<Symbol>,
    pub(crate) imports: Vec<crate::imports::Import>,
    pub(crate) impls: Vec<TraitImpl>,
    pub(crate) package: Option<String>,
}

pub fn extract_path(
    path: &Path,
    src: &str,
) -> Result<(Vec<Symbol>, Vec<crate::imports::Import>, Vec<TraitImpl>)> {
    let extracted = extract_path_with(path, src, ExtractMode::Index)?;
    Ok((extracted.symbols, extracted.imports, extracted.impls))
}

pub(crate) fn extract_path_with(path: &Path, src: &str, mode: ExtractMode) -> Result<Extracted> {
    if let Some(resources) = crate::resources::extract_path(path, src, mode)? {
        return Ok(Extracted {
            symbols: resources.0,
            ..Extracted::default()
        });
    }
    let family = Family::of(path).context("unsupported tracked source")?;
    if family == Family::Cue {
        return Ok(lang::cue::extract(src, mode));
    }
    let language = grammar(path).context("unsupported tracked source")?;
    extract_with(language, family, src, mode)
}

fn short_type(raw: &str) -> String {
    raw.split('<')
        .next()
        .unwrap_or(raw)
        .rsplit("::")
        .next()
        .unwrap_or(raw)
        .trim()
        .to_owned()
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TraitImpl {
    pub trait_name: String,
    pub type_name: String,
    pub line: usize,
}

fn extract_with(
    language: Language,
    family: Family,
    src: &str,
    mode: ExtractMode,
) -> Result<Extracted> {
    let with_chunks = mode.chunks();
    let parse_src = if family == Family::Cobol {
        lang::cobol::prepare_source(src)
    } else {
        std::borrow::Cow::Borrowed(src)
    };
    let tree = PARSER.with(|parser| {
        let mut parser = parser.borrow_mut();
        parser.set_language(&language)?;
        parser
            .parse(parse_src.as_ref(), None)
            .context("incomplete code parse")
    })?;
    if !family.legacy() {
        let (mut symbols, imports) =
            lang::extract_new(family, tree.root_node(), parse_src.as_ref(), mode);
        if family == Family::Cobol {
            lang::cobol::finish_extract(
                tree.root_node(),
                src,
                parse_src.as_ref(),
                &mut symbols,
                with_chunks,
            );
        }
        if family == Family::Sql {
            lang::sql::finish_extract(src, &mut symbols, with_chunks);
        }
        if mode.relations() {
            boundaries::attach(src, &mut symbols, mode);
        }
        let package = match family {
            Family::Go => lang::go::package_name(tree.root_node(), src),
            Family::Java | Family::Kotlin | Family::Groovy => {
                lang::jvm::package_name(tree.root_node(), src)
            }
            _ => None,
        };
        return Ok(Extracted {
            symbols,
            imports,
            impls: if mode.deep() {
                trait_impls(tree.root_node(), parse_src.as_ref())
            } else {
                Vec::new()
            },
            package,
        });
    }
    let semantic = mode.deep().then(|| {
        (
            types::Types::collect(tree.root_node(), src),
            http::Server::collect(tree.root_node(), src),
        )
    });
    let mut symbols: Vec<Symbol> = vec![];
    let mut returns = mode.deep().then(Vec::<ValueFlow>::new);
    let python = family == Family::Python;
    let mut bindings =
        (mode == ExtractMode::Fast || (python && mode.relations())).then(shadow::Bindings::default);
    let mut script_owners =
        (mode.deep() && lang::script_fields::supports(family)).then(std::collections::HashMap::new);
    let script_imports = lang::script_fields::supports(family)
        .then(|| crate::imports::extract(tree.root_node(), src));
    let script_tests = script_imports
        .as_ref()
        .map(|imports| lang::script_tests::registrations(tree.root_node(), src, imports));
    let mut assertions = rust_assertions::Assertions::default();
    // An explicit stack also handles very deeply nested generated expressions.
    let mut stack = vec![(tree.root_node(), String::new(), None::<usize>)];
    while let Some((node, mut owner, mut parent)) = stack.pop() {
        if let Some(bindings) = &mut bindings {
            bindings.observe(parent, node, src);
            if python {
                bindings.observe_python(parent, node, src);
            }
        }
        if with_chunks && let Some(i) = parent {
            symbols[i].observe_behavior(family, node, src);
        }
        if mode.relations()
            && let Some(i) = parent
            && let Some(mut call) = called(node, src, semantic.as_ref(), &symbols[i].qualified)
        {
            if family == Family::Rust && node.kind() == "macro_invocation" {
                assertions.observe(node, src, i);
            }
            let relation = mode.call_kind(node);
            call.returned = matches!(relation, "CALLS" | "ASYNC_CALLS")
                && returns.as_ref().is_some_and(|flows| flows[i].returns(node));
            let symbol = &mut symbols[i];
            if python
                && call.receiver != "*"
                && symbol.constructs.len() < 1024
                && lang::python::constructor_candidate(node)
            {
                let mut candidate = call.clone();
                candidate.inference = Some(crate::graph::CONSTRUCTOR_CANDIDATE.into());
                candidate.returned = false;
                symbol.constructs.insert(candidate);
            }
            if let Some((types, server)) = &semantic {
                if node.kind() == "macro_invocation"
                    && call.name == "json"
                    && let Some(value) = http::json_value(node, src, types, &symbol.qualified)
                {
                    server.record(&mut symbol.http, node, src, &symbol.qualified, &value);
                    symbol.calls.insert(value);
                }
                server.record(&mut symbol.http, node, src, &symbol.qualified, &call);
                for (_, line, operation) in &symbol.http.requests {
                    if let Some(request) = site(operation, "http", *line, 0)
                        && symbol.http_calls.len() < 256
                    {
                        symbol.http_calls.insert(request);
                    }
                }
                if matches!(relation, "CALLS" | "ASYNC_CALLS")
                    && returns
                        .as_ref()
                        .is_some_and(|flows| flows[i].forwards_parameter(family, node, src))
                    && symbol.data_flows.len() < 1024
                {
                    symbol.data_flows.insert(call.clone());
                }
            } else {
                http::record_endpoint(&mut symbol.http, node, src, &call);
            }
            match relation {
                "CONSTRUCTS" if symbol.constructs.len() < 1024 => {
                    symbol.constructs.insert(call);
                }
                "ASYNC_CALLS" if symbol.async_calls.len() < 1024 => {
                    symbol.async_calls.insert(call);
                }
                _ if symbol.calls.len() < 1024 => {
                    symbol.calls.insert(call);
                }
                _ => {}
            }
        }
        if node.kind() == "impl_item"
            && let Some(ty) = node.child_by_field_name("type")
        {
            owner = short_type(text(ty, src));
        }
        if mode.deep()
            && family == Family::Rust
            && let Some(i) = parent
        {
            rust_fields::observe(node, src, &mut symbols[i]);
        }
        let script_field = lang::script_fields::supports(family)
            .then(|| lang::script_fields::declaration(node, src))
            .flatten();
        let def = if let Some(name) = script_field {
            Some(("field", name))
        } else {
            let kind = definition(node, src).or_else(|| {
                (family == Family::Rust)
                    .then(|| rust_fields::definition(node))
                    .flatten()
            });
            script_tests
                .as_ref()
                .and_then(|registrations| registrations.get(&node.id()).copied())
                .map(|title| ("test", title))
                .or_else(|| kind.zip(node.child_by_field_name("name")))
                .or_else(|| indirect_definition(family, node, src))
        };
        if let Some((kind, id)) = def {
            let name = text(id, src);
            if name.is_empty() || name.len() > 180 {
                continue;
            }
            let qualified = if owner.is_empty() {
                name.into()
            } else {
                format!("{owner}::{name}")
            };
            if qualified.len() > 512 {
                continue;
            }
            if let Some(bindings) = &mut bindings {
                bindings.enter(parent);
            }
            // Adding a field symbol preserves the call owner of its initializer.
            if script_field.is_none() {
                parent = Some(symbols.len());
                owner.clone_from(&qualified);
            }
            if let Some(owners) = &mut script_owners
                && kind == "type"
                && matches!(
                    node.kind(),
                    "class_declaration" | "abstract_class_declaration"
                )
            {
                owners.insert(node.id(), qualified.clone());
            }
            let mut is_test = kind == "test"
                || !matches!(kind, "field" | "variant")
                    && (name.starts_with("test_") || name.ends_with("_test"));
            let mut attr = node.prev_named_sibling();
            while let Some(a) = attr.filter(|a| a.kind() == "attribute_item") {
                let label = text(a, src).split(['(', ']']).next().unwrap_or("");
                is_test |= label == "#[test" || label.ends_with("::test");
                attr = a.prev_named_sibling();
            }
            let chunks = if with_chunks {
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
                crate::chunk::split(node, src, docs)
            } else {
                Vec::new()
            };
            let (signature, body_hash, legacy_body_hash) = fingerprint(node, src, name);
            let (facts, flow) =
                if with_chunks && family == Family::Rust && node.kind() == "function_item" {
                    facts::collect(node, src, is_test)
                } else {
                    Default::default()
                };
            if let Some(returns) = &mut returns {
                returns.push(ValueFlow::collect(family, node, src));
            }
            symbols.push(Symbol {
                behavior: String::new(),
                facts,
                flow,
                http: Default::default(),
                is_test,
                name: name.into(),
                qualified,
                kind: kind.into(),
                start: node.start_position().row + 1,
                end: node.end_position().row + 1,
                chunks,
                calls: BTreeSet::new(),
                types: BTreeSet::new(),
                param_types: BTreeSet::new(),
                return_types: BTreeSet::new(),
                implements: BTreeSet::new(),
                extends: BTreeSet::new(),
                inherits: BTreeSet::new(),
                fields: BTreeSet::new(),
                writes: BTreeSet::new(),
                accesses: BTreeSet::new(),
                constructs: BTreeSet::new(),
                async_calls: BTreeSet::new(),
                data_flows: BTreeSet::new(),
                http_calls: BTreeSet::new(),
                emits: BTreeSet::new(),
                listens_on: BTreeSet::new(),
                handles_tool: BTreeSet::new(),
                handles_grpc: BTreeSet::new(),
                handles_graphql: BTreeSet::new(),
                handles_trpc: BTreeSet::new(),
                configures: BTreeSet::new(),
                resource_depends_on: BTreeSet::new(),
                tests: BTreeSet::new(),
                signature,
                docstring_bytes: if python && with_chunks && kind == "function" {
                    docstring_bytes(node, src)
                } else {
                    0
                },
                body_hash,
                legacy_body_hash: legacy_body_hash.into(),
                similarity_sketch: if mode.deep() && kind == "function" {
                    crate::similarity::sketch(node, src)
                } else {
                    None
                },
            });
        }
        if let Some(owners) = &script_owners
            && let Some(i) = parent
            && let Some((access, reads, writes)) = lang::script_fields::observe(node, src, owners)
        {
            lang::semantic::push_field_site(&mut symbols[i], access, reads, writes);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if child.named_child_count() > 0 || (python && child.kind() == "wildcard_import") {
                stack.push((child, owner.clone(), parent));
            }
        }
    }
    PARSER.with(|parser| {
        let mut parser = parser.borrow_mut();
        parser.set_language(&language)?;
        assertions.attach(&mut parser, src, &mut symbols, semantic.as_ref());
        Ok::<_, anyhow::Error>(())
    })?;
    if let Some(bindings) = bindings {
        bindings.prune_sites(&mut symbols, mode == ExtractMode::Fast);
    }
    symbols.sort_by_key(|s| s.start);
    if !mode.relations() {
        return Ok(Extracted {
            symbols,
            ..Extracted::default()
        });
    }
    if mode.deep() {
        lang::semantic::attach(family, tree.root_node(), src, &mut symbols);
    }
    boundaries::attach(src, &mut symbols, mode);
    Ok(Extracted {
        symbols,
        imports: script_imports.unwrap_or_else(|| crate::imports::extract(tree.root_node(), src)),
        impls: if mode.deep() {
            trait_impls(tree.root_node(), src)
        } else {
            Vec::new()
        },
        package: None,
    })
}

fn trait_impls(root: Node, src: &str) -> Vec<TraitImpl> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "impl_item" => {
                if let (Some(tr), Some(ty)) = (
                    node.child_by_field_name("trait"),
                    node.child_by_field_name("type"),
                ) {
                    let trait_name = text(tr, src)
                        .split('<')
                        .next()
                        .unwrap_or("")
                        .rsplit("::")
                        .next()
                        .unwrap_or("")
                        .trim();
                    let type_name = text(ty, src)
                        .split('<')
                        .next()
                        .unwrap_or("")
                        .rsplit("::")
                        .next()
                        .unwrap_or("")
                        .trim();
                    if !trait_name.is_empty()
                        && !type_name.is_empty()
                        && trait_name.len() <= 180
                        && type_name.len() <= 180
                    {
                        out.push(TraitImpl {
                            trait_name: trait_name.into(),
                            type_name: type_name.into(),
                            line: node.start_position().row + 1,
                        });
                    }
                }
            }
            "class_definition" => {
                if let (Some(name), Some(supers)) = (
                    node.child_by_field_name("name"),
                    node.child_by_field_name("superclasses"),
                ) {
                    let type_name = text(name, src);
                    let mut cursor = supers.walk();
                    for child in supers.named_children(&mut cursor) {
                        let trait_name = text(child, src)
                            .split('(')
                            .next()
                            .unwrap_or("")
                            .rsplit('.')
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !trait_name.is_empty() && trait_name.len() <= 180 {
                            out.push(TraitImpl {
                                trait_name: trait_name.into(),
                                type_name: type_name.into(),
                                line: node.start_position().row + 1,
                            });
                        }
                    }
                }
            }
            "class_declaration" | "abstract_class_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let type_name = text(name, src);
                    if let Some(heritage) = node.child_by_field_name("heritage").or_else(|| {
                        let mut cursor = node.walk();
                        node.named_children(&mut cursor)
                            .find(|c| c.kind() == "class_heritage")
                    }) {
                        let raw = text(heritage, src);
                        for part in raw.split(|c: char| !c.is_alphanumeric() && c != '_') {
                            if part.is_empty() || matches!(part, "extends" | "implements" | "class")
                            {
                                continue;
                            }
                            out.push(TraitImpl {
                                trait_name: part.into(),
                                type_name: type_name.into(),
                                line: node.start_position().row + 1,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    out
}

pub(crate) fn identifier_token(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "field_identifier"
            | "property_identifier"
            | "shorthand_property_identifier"
            | "shorthand_property_identifier_pattern"
            | "shorthand_field_identifier"
            | "type_identifier"
    )
}

pub(crate) fn call_target_ident(node: Node) -> Option<Node> {
    let mut function = match node.kind() {
        "call_expression" | "call" => node.child_by_field_name("function")?,
        "macro_invocation" => node.child_by_field_name("macro")?,
        "new_expression" => node.child_by_field_name("constructor")?,
        _ => return None,
    };
    while function.kind() == "generic_function" {
        function = function.child_by_field_name("function")?;
    }
    match function.kind() {
        "identifier" | "type_identifier" => Some(function),
        "field_expression" => function.child_by_field_name("field"),
        "member_expression" => function.child_by_field_name("property"),
        "scoped_identifier" => function.child_by_field_name("name"),
        "attribute" => function.child_by_field_name("attribute"),
        _ => None,
    }
}

/// Classify a call site using syntax that is stable across the supported
/// tree-sitter grammars. Explicit constructor and await sites get dedicated
/// relation families while ordinary calls remain CALLS.
pub(crate) fn call_relation(node: Node) -> &'static str {
    if matches!(
        node.kind(),
        "new_expression" | "object_creation_expression" | "instance_expression"
    ) {
        return "CONSTRUCTS";
    }
    let mut current = node.parent();
    while let Some(parent) = current {
        if matches!(parent.kind(), "await_expression" | "await") {
            return "ASYNC_CALLS";
        }
        if matches!(
            parent.kind(),
            "function_item"
                | "function_definition"
                | "function_declaration"
                | "method_definition"
                | "method_declaration"
                | "function_expression"
                | "arrow_function"
        ) {
            break;
        }
        current = parent.parent();
    }
    "CALLS"
}

pub(crate) fn forwards_parameter(node: Node, src: &str) -> bool {
    let Some(arguments) = node
        .child_by_field_name("arguments")
        .or_else(|| node.child_by_field_name("argument_list"))
    else {
        return false;
    };
    let mut current = node.parent();
    let function = loop {
        let Some(ancestor) = current else {
            return false;
        };
        if matches!(
            ancestor.kind(),
            "function_item"
                | "function_definition"
                | "function_declaration"
                | "method_definition"
                | "method_declaration"
                | "function_expression"
                | "arrow_function"
        ) {
            break ancestor;
        }
        current = ancestor.parent();
    };
    let Some(parameters) = function.child_by_field_name("parameters") else {
        return false;
    };
    let mut names = BTreeSet::new();
    let mut stack = vec![parameters];
    while let Some(current) = stack.pop() {
        if let Some(name) = current.child_by_field_name("name") {
            names.insert(text(name, src).to_owned());
        } else if matches!(
            current.kind(),
            "identifier" | "simple_identifier" | "shorthand_property_identifier_pattern"
        ) {
            names.insert(text(current, src).to_owned());
        }
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    let mut stack = vec![arguments];
    while let Some(current) = stack.pop() {
        if matches!(
            current.kind(),
            "identifier" | "simple_identifier" | "shorthand_property_identifier"
        ) && names.contains(text(current, src))
        {
            return true;
        }
        let mut cursor = current.walk();
        for child in current.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    false
}

fn fingerprint(node: Node, src: &str, name: &str) -> (String, String, String) {
    let signature = declaration(node, src);
    let name_node = node.child_by_field_name("name").or_else(|| {
        (node.kind() == "field_definition")
            .then(|| node.child_by_field_name("property"))
            .flatten()
    });
    (
        signature,
        lang::symbol_body_hash(node, src, name, name_node),
        legacy_parse_body_hash(node, src, name),
    )
}

/// Pre-PR `main` raw-text body hash for the legacy tree-sitter families.
/// The digest is taken from the exact symbol node the extractor hashed.
fn legacy_parse_body_hash(node: Node, src: &str, name: &str) -> String {
    let start = node.start_byte();
    let mut ranges = Vec::new();
    if let Some(declared) = node.child_by_field_name("name").or_else(|| {
        (node.kind() == "field_definition")
            .then(|| node.child_by_field_name("property"))
            .flatten()
    }) && text(declared, src) == name
    {
        ranges.push((declared.start_byte(), declared.end_byte()));
    }
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if let Some(target) = call_target_ident(current)
            && identifier_token(target.kind())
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

/// Recompute pre-`ast1` body hashes for symbols in `src`. Used when a stored
/// memory locus still carries a legacy raw-text digest.
pub fn legacy_body_hashes(path: &Path, src: &str) -> Result<Vec<(String, String, String)>> {
    let (symbols, _, _) = extract_path(path, src)?;
    Ok(symbols
        .into_iter()
        .map(|symbol| (symbol.name, symbol.qualified, symbol.legacy_body_hash.0))
        .collect())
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

fn docstring_bytes(node: Node, src: &str) -> usize {
    let Some(expr) = body_node(node)
        .and_then(|body| body.named_child(0))
        .filter(|stmt| stmt.kind() == "expression_statement")
        .and_then(|stmt| stmt.named_child(0))
        .filter(|expr| matches!(expr.kind(), "string" | "concatenated_string"))
    else {
        return 0;
    };
    // Match the whitespace-normalized redacted text used by the FTS writer.
    text(expr, src)
        .lines()
        .map(crate::chunk::redacted_line)
        .flat_map(str::split_whitespace)
        .map(|word| word.len() + 1)
        .sum::<usize>()
        .saturating_sub(1)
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
