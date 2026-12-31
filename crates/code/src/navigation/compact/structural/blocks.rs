//! Structural boundaries are 1-based and inclusive, like the wire format.
//! Store only offsets and costs. A cache hit still requires fresh verified bytes.
use super::*;
use std::sync::{Arc, Mutex};
use tree_sitter::{Node, Parser};

pub(super) const TARGET: usize = 72;
type Span = (usize, usize);
pub(super) struct Condition {
    pub owner: usize,
    pub consequence: usize,
    pub start: usize,
    pub end: usize,
    first: tree_sitter::Point,
    last: tree_sitter::Point,
}

// Only a guaranteed transfer of control can guard a subsequent sibling.
// Walk through the final statement of a block, never into a nested branch.
fn exits(mut n: Node<'_>) -> bool {
    loop {
        match n.kind() {
            "return_statement"
            | "return_expression"
            | "throw_statement"
            | "raise_statement"
            | "break_statement"
            | "break_expression"
            | "continue_statement"
            | "continue_expression" => return true,
            "block" | "statement_block" | "compound_statement" | "expression_statement" => {
                let Some(last) = n
                    .named_children(&mut n.walk())
                    .filter(|c| !c.is_extra())
                    .last()
                else {
                    return false;
                };
                n = last;
            }
            _ => return false,
        }
    }
}

pub(in crate::navigation) struct Layout {
    pub(super) statements: Vec<statements::Statement>,
    pub(super) chunks: Vec<Span>,
    pub(super) links: Vec<(usize, usize)>,
    pub(super) prefix: Vec<usize>,
    pub(super) bindings: Vec<(usize, usize, usize, usize, bool)>,
    pub(super) conditions: Vec<Condition>,
    pub(super) identifiers: Vec<(usize, usize, usize)>,
    pub(super) guards: Vec<(usize, usize)>,
    pub(super) initializers: HashMap<(String, String), Vec<usize>>,
    pub(super) tuples: HashMap<(String, usize), String>,
    pub(super) projections: HashMap<(usize, usize), usize>,
    pub(super) comments: Vec<bool>,
    pub(in crate::navigation::compact) tests: Vec<bool>,
    pub(in crate::navigation::compact) accesses: Vec<(usize, usize, usize, Role)>,
}
#[derive(Default)]
pub(in crate::navigation) struct Layouts(Mutex<VecDeque<(String, String, Arc<Layout>)>>);

impl Layouts {
    pub(in crate::navigation::compact) fn get(&self, f: &File) -> Arc<Layout> {
        let mut cache = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = cache
            .iter()
            .position(|(p, h, _)| p == &f.path && h == &f.hash)
        {
            let entry = cache.remove(i).unwrap();
            let layout = entry.2.clone();
            cache.push_front(entry);
            return layout;
        }
        let layout = Arc::new(Layout::new(f));
        cache.push_front((f.path.clone(), f.hash.clone(), layout.clone()));
        let mut units = 0;
        cache.retain(|(_, _, l)| {
            units += l.tuples.len() * 7
                + l.initializers
                    .iter()
                    .map(|((a, b), v)| 4 + (a.len() + b.len()) / 8 + v.len())
                    .sum::<usize>()
                + l.tuples
                    .iter()
                    .map(|((a, _), b)| (a.len() + b.len()) / 8)
                    .sum::<usize>()
                + (l.comments.len() + l.tests.len()) / 8
                + l.projections.len() * 3
                + 5 * l.bindings.len()
                + 3 * l.identifiers.len()
                + 4 * l.accesses.len()
                + 2 * l.guards.len()
                + 7 * l.conditions.len()
                + 4 * l.statements.len()
                + l.prefix.len()
                + 2 * (l.chunks.len() + l.links.len());
            units <= 512 * 1024
        });
        cache.truncate(64);
        layout
    }
}

impl Layout {
    fn new(f: &File) -> Self {
        let mut out = Self {
            statements: vec![],
            chunks: vec![],
            links: vec![],
            prefix: vec![0],
            bindings: vec![],
            conditions: vec![],
            identifiers: vec![],
            accesses: vec![],
            guards: vec![],
            initializers: HashMap::new(),
            tuples: HashMap::new(),
            projections: HashMap::new(),
            comments: vec![false; f.lines.len()],
            tests: vec![false; f.lines.len()],
        };
        for line in &f.lines {
            // Lines above the excerpt limit cannot be emitted. Treat them as
            // standalone overflow instead of running BPE on minified files.
            let cost = if line.len() > 2048 {
                TARGET
            } else {
                token_count(line)
            };
            out.prefix.push(out.prefix.last().unwrap() + 1 + cost);
        }
        let src = f.lines.join("\n");
        let mut parser = Parser::new();
        if let Some(lang) = crate::parse::grammar(Path::new(&f.path))
            && parser.set_language(&lang).is_ok()
            && let Some(tree) = parser.parse(&src, None)
        {
            let root = tree.root_node();
            let mut nodes = vec![(root, 0, None)];
            let mut shadow = crate::parse::shadow::Scopes::default();
            let family = crate::lang::Family::of(Path::new(&f.path));
            let js = matches!(
                family,
                Some(crate::lang::Family::JavaScript | crate::lang::Family::TypeScript)
            );
            let mut owners = HashSet::new();
            let mut duplicates = HashSet::new();
            let mut locals = vec![];
            while let Some((n, parent, enclosing)) = nodes.pop() {
                if let Some(access) = super::super::flow::access(n) {
                    out.accesses.push(access);
                }
                let function = crate::parse::function_boundary(n);
                if let Some(family) = family
                    && (function || n.kind() == "mod_item")
                {
                    let name = n
                        .child_by_field_name("name")
                        .map_or("", |node| &src[node.byte_range()]);
                    let test_module = n.kind() == "mod_item"
                        && (name == "tests"
                            || std::iter::successors(n.prev_named_sibling(), |a| {
                                a.prev_named_sibling()
                            })
                            .take_while(|a| a.kind() == "attribute_item")
                            .any(|a| {
                                src[a.byte_range()].split_whitespace().collect::<String>()
                                    == "#[cfg(test)]"
                            }));
                    if test_module || crate::lang::semantic::is_test_name(family, name, n, &src) {
                        let start = n.start_position().row;
                        let end = (n.end_position().row + 1).min(f.lines.len());
                        if start < end {
                            out.tests[start..end].fill(true);
                        }
                    }
                }
                let (owner, scope) = if function {
                    // Rust function items cannot capture their surroundings.
                    let outer = if n.kind() == "function_item" {
                        None
                    } else {
                        enclosing
                    };
                    (n.start_position().row + 1, Some(shadow.enter(outer)))
                } else if parent != 0
                    && ((family == Some(crate::lang::Family::Rust) && n.kind() == "block")
                        || (js
                            && matches!(
                                n.kind(),
                                "statement_block"
                                    | "for_statement"
                                    | "for_in_statement"
                                    | "catch_clause"
                                    | "switch_body"
                            )))
                {
                    (parent, Some(shadow.block(enclosing)))
                } else {
                    (parent, enclosing)
                };
                if let Some(scope) = scope {
                    shadow.observe(scope, n, &src, family);
                    if n.kind() == "identifier"
                        && !n
                            .parent()
                            .is_some_and(|p| p.child_by_field_name("attribute") == Some(n))
                    {
                        locals.push((scope, n));
                    }
                }
                if n.kind() == "struct_item"
                    && let Some(name) = n.child_by_field_name("name")
                {
                    // Count owners before filtering the slot type. Even an
                    // unsupported declaration can hide a simple one.
                    let owner = &src[name.byte_range()];
                    if !owners.insert(owner) {
                        duplicates.insert(owner);
                    } else if let Some(body) = n
                        .child_by_field_name("body")
                        .filter(|b| b.kind() == "ordered_field_declaration_list")
                    {
                        let mut parameters = HashSet::new();
                        if let Some(params) = n.child_by_field_name("type_parameters") {
                            for param in params.named_children(&mut params.walk()) {
                                if param.kind() == "type_parameter"
                                    && let Some(id) = param.child_by_field_name("name")
                                {
                                    parameters.insert(&src[id.byte_range()]);
                                }
                            }
                        }
                        for (i, ty) in body
                            .children_by_field_name("type", &mut body.walk())
                            .enumerate()
                        {
                            let value = &src[ty.byte_range()];
                            if ty.kind() == "type_identifier" && !parameters.contains(value) {
                                out.tuples.insert((owner.to_owned(), i), value.to_owned());
                            }
                        }
                    }
                }
                if n.kind() == "call_expression"
                    && let Some(call) = n.child_by_field_name("function")
                    && let Some(method) = call.child_by_field_name("field")
                    && let Some(receiver) = call.child_by_field_name("value")
                    && receiver
                        .child_by_field_name("value")
                        .is_some_and(|v| v.kind() == "self")
                    && let Some(field) = receiver.child_by_field_name("field")
                    && let Ok(idx) = src[field.byte_range()].parse::<usize>()
                {
                    let pos = method.start_position();
                    out.projections.insert((pos.row + 1, pos.column + 1), idx);
                }
                if owner != 0
                    && let Some(stmt) = statements::Statement::read(n, owner)
                {
                    out.statements.push(stmt);
                }
                if owner != 0
                    && let Some(target) = match n.kind() {
                        "field_initializer" => n.child_by_field_name("field"),
                        "assignment_expression" | "assignment" => n.child_by_field_name("left"),
                        _ => None,
                    }
                    && matches!(target.kind(), "identifier" | "field_identifier")
                {
                    let a = target.start_position();
                    let b = target.end_position();
                    if a.row == b.row {
                        if n.kind() == "field_initializer"
                            && let Some(ty) = n
                                .parent()
                                .and_then(|x| x.parent())
                                .and_then(|x| x.child_by_field_name("name"))
                        {
                            out.initializers
                                .entry((
                                    src[ty.byte_range()].to_owned(),
                                    src[target.byte_range()].to_owned(),
                                ))
                                .or_default()
                                .push(a.row + 1);
                        }
                        out.bindings.push((
                            a.row + 1,
                            a.column,
                            b.column,
                            owner,
                            n.kind() == "field_initializer",
                        ));
                    }
                }
                if owner != 0
                    && matches!(
                        n.kind(),
                        "identifier" | "field_identifier" | "property_identifier"
                    )
                {
                    let a = n.start_position();
                    let b = n.end_position();
                    if a.row == b.row {
                        out.identifiers.push((a.row + 1, a.column, b.column));
                    }
                }
                if owner != 0
                    && let Some(condition) = n.child_by_field_name("condition")
                {
                    let start = n.start_position().row + 1;
                    let end = n.end_position().row + 1;
                    let stop = condition.end_position().row + 1;
                    if stop <= f.lines.len() && out.cost(start, stop) <= TARGET {
                        let end = if end <= f.lines.len() && out.cost(start, end) <= TARGET {
                            end
                        } else {
                            stop
                        };
                        out.conditions.push(Condition {
                            consequence: n
                                .child_by_field_name("consequence")
                                .map_or(stop, |b| b.end_position().row + 1),
                            owner,
                            start,
                            end,
                            first: condition.start_position(),
                            last: condition.end_position(),
                        });
                    }
                    if stop > start && stop <= f.lines.len() && out.cost(start, stop) <= TARGET {
                        out.guards.push((start, stop));
                    }
                    let stmt = n
                        .parent()
                        .filter(|p| p.kind() == "expression_statement")
                        .unwrap_or(n);
                    if matches!(n.kind(), "if_statement" | "if_expression")
                        && n.child_by_field_name("alternative").is_none()
                        && let Some(body) = n.child_by_field_name("consequence")
                        && let Some(next) = std::iter::successors(stmt.next_named_sibling(), |c| {
                            c.next_named_sibling()
                        })
                        .find(|c| !c.is_extra() && !c.kind().contains("comment"))
                    {
                        let line = next.start_position().row + 1;
                        // A branch that assigns a value consumed immediately
                        // afterwards also controls the result.
                        let assigned = body
                            .named_children(&mut body.walk())
                            .filter_map(|stmt| {
                                let assign = if stmt.kind() == "expression_statement" {
                                    stmt.named_child(0)?
                                } else {
                                    stmt
                                };
                                if !matches!(
                                    assign.kind(),
                                    "assignment"
                                        | "assignment_expression"
                                        | "assignment_statement"
                                        | "augmented_assignment"
                                        | "augmented_assignment_expression"
                                        | "compound_assignment_expr"
                                ) {
                                    return None;
                                }
                                let lhs = assign.child_by_field_name("left")?;
                                (lhs.kind() == "identifier").then(|| &src[lhs.byte_range()])
                            })
                            .collect::<HashSet<_>>();
                        let feeds = if assigned.is_empty()
                            || line > f.lines.len()
                            || out.cost(start, line) > TARGET
                        {
                            false
                        } else {
                            let mut stack = vec![next];
                            let mut found = false;
                            while let Some(node) = stack.pop() {
                                if node.start_position().row + 1 != line
                                    || crate::parse::function_boundary(node)
                                {
                                    continue;
                                }
                                if node.kind() == "identifier"
                                    && assigned.contains(&src[node.byte_range()])
                                {
                                    found = true;
                                    break;
                                }
                                stack.extend(node.named_children(&mut node.walk()));
                            }
                            found
                        };
                        if (feeds || exits(body))
                            && line > end
                            && line <= f.lines.len()
                            && out.cost(start, line) <= TARGET
                        {
                            out.guards.push((start, line));
                        }
                    }
                }
                if n.kind().contains("comment") {
                    let a = n.start_position().row;
                    let pos = n.end_position();
                    let b = pos.row.saturating_sub(usize::from(pos.column == 0));
                    if a <= b
                        && b < f.lines.len()
                        && f.lines[a]
                            .get(..n.start_position().column)
                            .is_some_and(|s| s.trim().is_empty())
                        && (pos.column == 0
                            || f.lines[b]
                                .get(pos.column..)
                                .is_some_and(|s| s.trim().is_empty()))
                    {
                        out.comments[a..=b].fill(true);
                    }
                } else {
                    nodes.extend(n.named_children(&mut n.walk()).map(|c| (c, owner, scope)));
                }
            }
            out.tuples
                .retain(|(name, _), _| !duplicates.contains(name.as_str()));
            // Do not cast file-symbol votes for parameters or locals.
            // Keep attribute names, even on a locally bound receiver.
            let hidden = locals
                .into_iter()
                .filter_map(|(scope, n)| {
                    let pos = n.start_position();
                    shadow
                        .shadows(scope, &src[n.byte_range()], n.start_byte())
                        .then_some((pos.row + 1, pos.column))
                })
                .collect::<HashSet<_>>();
            out.identifiers
                .retain(|&(line, col, _)| !hidden.contains(&(line, col)));
            out.guards
                .sort_unstable_by_key(|&(start, next)| (next, start));
            out.identifiers.sort_unstable();
            out.statements.sort_by_key(|s| s.start);
            out.split(root, 1, f.lines.len(), 0);
            out.links = flow::dependencies(root, &src);
        } else {
            out.fallback(1, f.lines.len());
        }
        out
    }

    pub(super) fn inputs<'a>(
        &'a self,
        f: &'a File,
        condition: &'a Condition,
    ) -> impl Iterator<Item = &'a str> {
        let first = condition.first;
        let last = condition.last;
        let i = self
            .identifiers
            .partition_point(|&(n, a, _)| (n, a) < (first.row + 1, first.column));
        self.identifiers[i..]
            .iter()
            .take_while(move |&&(n, _, b)| (n, b) <= (last.row + 1, last.column))
            .filter_map(|&(n, a, b)| f.lines.get(n - 1)?.get(a..b))
    }

    pub(super) fn names<'a>(
        &'a self,
        f: &'a File,
        start: usize,
        end: usize,
    ) -> impl Iterator<Item = &'a str> {
        let i = self.identifiers.partition_point(|&(n, _, _)| n < start);
        self.identifiers[i..]
            .iter()
            .take_while(move |&&(n, _, _)| n <= end)
            .filter_map(|&(n, a, b)| f.lines.get(n - 1)?.get(a..b))
    }

    pub(super) fn cost(&self, start: usize, end: usize) -> usize {
        self.prefix[end] - self.prefix[start - 1]
    }

    fn fallback(&mut self, mut start: usize, end: usize) {
        while start <= end {
            let cap = self.prefix[start - 1] + TARGET;
            let stop = self.prefix[start..=end]
                .partition_point(|&v| v <= cap)
                .max(1)
                + start
                - 1;
            self.chunks.push((start, stop));
            start = stop + 1;
        }
    }

    // Only sibling statements share a block. Keep declarations, oversized
    // children and recovery nodes separate. Never duplicate a shared line.
    fn split(&mut self, node: Node<'_>, start: usize, end: usize, depth: usize) {
        if start > end {
            return;
        }
        if depth >= 64 || node.is_error() || start == end {
            self.fallback(start, end);
            return;
        }
        let mut cursor = node.walk();
        let mut first = start;
        let mut next = start;
        for child in node.named_children(&mut cursor) {
            let a = (child.start_position().row + 1).max(next);
            let pos = child.end_position();
            let b = (pos.row + usize::from(pos.column > 0)).min(end);
            if a > b {
                continue;
            }
            let separate = crate::parse::function_boundary(child)
                || child.is_extra()
                || child.is_error()
                || self.cost(a, b) > TARGET;
            if separate || self.cost(first, b) > TARGET {
                self.fallback(first, next - 1);
                first = next;
            }
            if separate {
                self.fallback(first, a - 1);
                if self.cost(a, b) > TARGET || child.has_error() {
                    self.split(child, a, b, depth + 1);
                } else {
                    self.chunks.push((a, b));
                }
                first = b + 1;
            }
            next = b + 1;
        }
        self.fallback(first, end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn layout(text: &str, path: &str) -> Layout {
        Layout::new(&File {
            path: path.into(),
            hash: String::new(),
            lines: text.lines().map(str::to_owned).collect(),
        })
    }
    #[test]
    fn field_roles_follow_syntax_and_ignore_quoted_assignments() {
        for (path, src) in [
            (
                "lib.rs",
                "fn run() {\n let obj = Options { flag: compute() };\n obj.flag=next;\n read(obj.flag);\n obj.flag();\n // obj.flag = bad;\n let s = \"obj.flag = bad;\";\n}",
            ),
            (
                "app.ts",
                "function run() {\n const obj = { flag: compute() };\n obj.flag=next;\n read(obj.flag);\n obj.flag();\n // obj.flag = bad;\n const s = \"obj.flag = bad;\";\n}",
            ),
            (
                "main.go",
                "package main; func run() {\n obj.flag = true\n (obj.flag), x = next, 1\n x = obj.flag\n obj.flag()\n // obj.flag = bad\n s := \"obj.flag = bad\"\n}",
            ),
        ] {
            let tree = layout(src, path);
            let mut roles = tree
                .accesses
                .iter()
                .map(|&(n, a, b, role)| {
                    assert_eq!(&src.lines().nth(n - 1).unwrap()[a..b], "flag");
                    (n, role)
                })
                .collect::<Vec<_>>();
            roles.sort_by_key(|r| r.0);
            assert!(
                roles
                    == [
                        (2, Role::Write),
                        (3, Role::Write),
                        (4, Role::Read),
                        (5, Role::Call)
                    ],
                "{path}"
            );
        }
    }

    #[test]
    fn inline_tests_stop_at_their_syntax_boundary() {
        let tree = layout(
            "#[cfg(test)]\nmod helpers {\n fn example() {}\n}\nfn ordinary() {}\n#[test]\nfn example() {}\nfn later() {}",
            "lib.rs",
        );
        assert!(tree.tests[2] && tree.tests[6]);
        assert!(!tree.tests[4] && !tree.tests[7]);
    }

    #[test]
    fn distinguish_guard_inputs_from_its_body_and_literal_text() {
        let f=File{path:"sample.py".into(),hash:String::new(),lines:
            "def handle(job, flag):\n    if job.ready and flag:\n        send('other')\n    return job\n".lines().map(str::to_owned).collect()};
        let tree = Layout::new(&f);
        assert_eq!(tree.conditions[0].end, 3);
        assert!(tree.guards.is_empty());
        assert_eq!(
            tree.inputs(&f, &tree.conditions[0]).collect::<Vec<_>>(),
            ["ready"]
        );
        assert_eq!(tree.names(&f, 3, 3).collect::<Vec<_>>(), ["send"]);
    }

    #[test]
    fn inline_body_and_ordinary_branches_do_not_vote_as_guards() {
        let f = File {
            path: "a.py".into(),
            hash: String::new(),
            lines: "def run(ok):\n    if ok: send(payload)\n    return 1"
                .lines()
                .map(str::to_owned)
                .collect(),
        };
        let l = Layout::new(&f);
        assert!(l.inputs(&f, &l.conditions[0]).next().is_none());
        assert!(l.guards.is_empty());
        let l = layout(
            "def run(ok):\n    if not ok:\n        # bail\n        return\n    # continue\n    send()",
            "a.py",
        );
        assert_eq!(l.guards, [(2, 6)]);
    }

    #[test]
    fn guard_must_exit_or_assign_a_consumed_value() {
        let tree = layout(
            "def run(flag):\n    if flag:\n        answer = 42\n    return answer",
            "a.py",
        );
        assert_eq!(tree.guards, [(2, 4)]);
        let tree = layout(
            "def run(flag):\n    if flag:\n        answer = 42\n    return default",
            "a.py",
        );
        assert!(tree.guards.is_empty());
    }

    #[test]
    fn guard_inputs_respect_local_bindings_and_assignment_kinds() {
        let f=File{path:"a.py".into(),hash:String::new(),lines:"def f(foo):\n    bar = 1\n    if foo and bar and baz:\n        value + 1\n    return value".lines().map(str::to_owned).collect()};
        let tree = Layout::new(&f);
        assert_eq!(
            tree.inputs(&f, &tree.conditions[0]).collect::<Vec<_>>(),
            ["baz"]
        );
        assert!(tree.guards.is_empty());
        let tree = layout(
            "def f(ok):\n    if ok:\n        value += 1\n    return value",
            "a.py",
        );
        assert_eq!(tree.guards, [(2, 4)]);
    }
    #[test]
    fn tuple_projection_uses_the_receiver_and_slot() {
        let tree = layout(
            "struct Proxy(A, B);\nimpl Proxy {\nfn read(&self) { self.1.read() }\nfn other(&self) { other.0.read() }\n}",
            "a.rs",
        );
        assert_eq!(tree.tuples[&("Proxy".into(), 1)], "B");
        assert_eq!(tree.projections.len(), 1);
        assert_eq!(
            tree.projections[&(3, "fn read(&self) { self.1.".len() + 1)],
            1
        );
        let l = layout(
            "fn f(&self){\nother.0.len(); self.1.touch();\nself.0\n .len();\n}",
            "a.rs",
        );
        assert_eq!(l.projections.len(), 2);
        assert_eq!(l.projections[&(2, "other.0.len(); self.1.".len() + 1)], 1);
        assert_eq!(l.projections[&(4, 3)], 0);
    }

    #[test]
    fn ambiguous_tuple_owner_in_another_module_fails_closed() {
        let tree = layout("struct Proxy(A);\nmod inner { struct Proxy(B); }", "a.rs");
        assert!(tree.tuples.is_empty());
    }

    fn inputs(path: &str, src: &str) -> Vec<String> {
        let file = File {
            path: path.into(),
            hash: String::new(),
            lines: src.lines().map(str::to_owned).collect(),
        };
        let l = Layout::new(&file);
        l.inputs(&file, &l.conditions[0])
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn tuple_parameter_does_not_resolve_through_a_same_named_import() {
        let l = layout(
            "use crate::real::Backend as Inner;\nstruct Proxy<Inner>(Inner, Concrete);",
            "a.rs",
        );
        assert!(!l.tuples.contains_key(&("Proxy".into(), 0)));
        assert_eq!(l.tuples[&("Proxy".into(), 1)], "Concrete");
    }

    #[test]
    fn unsupported_slot_also_makes_a_duplicate_owner_ambiguous() {
        let l = layout(
            "struct Proxy(A); mod inner { struct Proxy(Vec<B>); }",
            "a.rs",
        );
        assert!(l.tuples.is_empty());
    }

    #[test]
    fn python_conditions_respect_walrus_and_explicit_scope() {
        assert_eq!(
            inputs(
                "a.py",
                "def f():\n    if (ready := check()) and ready: pass"
            ),
            ["check"]
        );
        assert_eq!(
            inputs(
                "a.py",
                "def f():\n    global ready\n    ready = check()\n    if ready: pass"
            ),
            ["ready"]
        );
        assert_eq!(
            inputs("a.py", "def f():\n    if ready: pass\n    ready = check()"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn captured_names_do_not_vote_for_file_symbols() {
        assert_eq!(
            inputs(
                "a.py",
                "def outer(ready, allowed):\n    def inner():\n        nonlocal allowed\n        if ready and allowed and valid: pass"
            ),
            ["valid"]
        );
    }

    #[test]
    fn rust_let_visibility_starts_after_the_initializer_and_ends_at_block_exit() {
        assert_eq!(
            inputs(
                "a.rs",
                "fn f() { { let x = false; } let y = true; if ready() && x() && y { send(); } let ready = false; }"
            ),
            ["ready", "x"]
        );
        assert_eq!(
            inputs(
                "a.rs",
                "fn f() { let ready = if ready() { true } else { false }; }"
            ),
            ["ready"]
        );
    }

    #[test]
    fn javascript_capture_respects_block_and_function_scoped_bindings() {
        for path in ["a.js", "a.ts"] {
            let src = "function outer() { { let ready=false; var local=true; } function inner(){ if (ready() && allowed() && local) return; } }";
            assert_eq!(inputs(path, src), ["ready", "allowed"]);
            assert_eq!(
                inputs(
                    path,
                    "function outer() { { const ready=() => true; function inner(){ if (ready() && allowed()) return; } } }"
                ),
                ["allowed"]
            );
        }
    }

    #[test]
    fn javascript_augmented_write_controls_return_but_arithmetic_does_not() {
        let l = layout(
            "function f(flag) {\n if (flag) {\n value += 1;\n }\n return value;\n}",
            "a.js",
        );
        assert_eq!(l.guards, [(2, 5)]);
        assert!(
            layout(
                "function f(flag) {\n if (flag) {\n value + 1;\n }\n return value;\n}",
                "a.js"
            )
            .guards
            .is_empty()
        );
    }

    #[test]
    fn capture_assignment_targets_and_keep_identifier_byte_offsets() {
        let src = "fn run(x:i32) {\n let mut résumé=0;\n résumé = x; // ignored = x\n let y=Report{total: résumé};\n}";
        let tree = layout(src, "sample.rs");
        let lines = src.lines().collect::<Vec<_>>();
        let mut names = tree
            .bindings
            .iter()
            .map(|&(n, a, b, ..)| &lines[n - 1][a..b])
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["résumé", "total"]);
    }

    #[test]
    fn multiline_conditions_and_following_functions_stay_separate() {
        let src = "def done(task):\n    if (task.started\n        and task.finished):\n        return True\ndef later():\n    unrelated()";
        let tree = layout(src, "sample.py");
        assert_eq!(tree.conditions[0].end, 4);
        assert_eq!(tree.guards, [(2, 3)]);
    }

    #[test]
    fn excludes_comment_only_lines_even_when_node_includes_newline() {
        let l = layout(
            "/// description\n/// next\nfn test() { work(); } // inline",
            "a.rs",
        );
        assert_eq!(l.comments, [true, true, false]);
    }
    #[test]
    fn cache_rechecks_the_digest_and_isolates_oversized_lines() {
        let cache = Layouts::default();
        let mut file = File {
            path: "x.txt".into(),
            hash: "old".into(),
            lines: vec!["first".into()],
        };
        let first = cache.get(&file);
        assert!(Arc::ptr_eq(&first, &cache.get(&file)));
        file.hash = "new".into();
        file.lines.extend(["x".repeat(2049), "last".into()]);
        assert_eq!(cache.get(&file).chunks, [(1, 1), (2, 2), (3, 3)]);
    }
    #[test]
    fn preserves_siblings_and_does_not_merge_functions() {
        let l = layout("fn a() {\n  x();\n  y();\n}\nfn b() {}", "a.rs");
        assert_eq!(l.chunks, [(1, 4), (5, 5)]);
    }
    #[test]
    fn split_large_and_recover_without_dropped_or_duplicate_lines() {
        for path in ["x.py", "x.unknown"] {
            let body = format!(
                "def f(x):\n{}    return x\ndef broken(\n",
                "    consume(x)\n".repeat(90)
            );
            let l = layout(&body, path);
            assert!(l.chunks.len() > 2);
            let lines: Vec<_> = l
                .chunks
                .iter()
                .flat_map(|&(a, b)| {
                    assert!(l.cost(a, b) <= TARGET);
                    a..=b
                })
                .collect();
            assert_eq!(lines, (1..=body.lines().count()).collect::<Vec<_>>());
        }
    }
}
