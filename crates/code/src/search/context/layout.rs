//! Source coordinates for complete syntax windows and short guarded assignments.
use super::{CodeIndex, ContextExcerpt, HashSet, Path, Result, gaps, params, sensitive};
use crate::search::{self, stem};
use rusqlite::OptionalExtension;
use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, LazyLock, Mutex},
};

pub(super) struct Request<'a> {
    pub source: &'a str,
    pub names: &'a HashSet<&'a str>,
    pub terms: &'a HashSet<&'a str>,
    pub definitions: &'a [ContextExcerpt],
    pub wrapper: bool,
}

#[derive(Default)]
pub(super) struct Layout {
    pub(super) cuts: Vec<usize>,
    changes: Vec<Change>,
    defaults: Vec<DefaultWrite>,
    slots: Vec<Slot>,
}

#[derive(Debug, PartialEq)]
struct DefaultWrite {
    line: usize,
    lhs: Range<usize>,
    scope_end: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Site {
    Function { start: usize, end: usize },
    Call { line: usize, col: usize },
}

struct Slot {
    site: Site,
    position: usize,
    name: Range<usize>,
}

// Record positions while the syntax tree is live. A comma inside an object
// or string is never a separator here. A spread makes later slots uncertain.
fn record_slots(list: tree_sitter::Node<'_>, slots: &mut Vec<Slot>) {
    let Some(owner) = list.parent().filter(|_| !list.has_error()) else {
        return;
    };
    let site = match list.kind() {
        "formal_parameters" if crate::parse::function_boundary(owner) => Site::Function {
            start: owner.start_position().row + 1,
            end: owner.end_position().row + 1,
        },
        "arguments" if owner.kind() == "call_expression" => {
            let Some(name) = owner
                .child_by_field_name("function")
                .filter(|n| n.kind() == "identifier")
            else {
                return;
            };
            let point = name.start_position();
            Site::Call {
                line: point.row + 1,
                col: point.column + 1,
            }
        }
        _ => return,
    };
    let before = slots.len();
    let mut cursor = list.walk();
    for (position, node) in list
        .named_children(&mut cursor)
        .filter(|n| !n.is_extra())
        .enumerate()
    {
        let name = match node.kind() {
            "identifier" => Some(node),
            "required_parameter" if node.child_by_field_name("value").is_none() => node
                .child_by_field_name("pattern")
                .filter(|p| p.kind() == "identifier"),
            _ => None,
        };
        if let Some(name) = name {
            slots.push(Slot {
                site,
                position,
                name: name.byte_range(),
            });
        } else if matches!(site, Site::Function { .. }) || node.kind() == "spread_element" {
            slots.truncate(before);
            return;
        }
    }
}

struct Change {
    field: Range<usize>,
    member: bool,
    copy: bool,
    start: usize,
    end: usize,
}

fn executable(lines: &[&str]) -> String {
    lines
        .iter()
        .map(|s| crate::navigation::code_line(s))
        .collect::<Vec<_>>()
        .join(" ")
}

fn support(text: &str, terms: &HashSet<&str>) -> usize {
    let normalized = search::context_concepts::code_terms(text);
    search::query_terms(&normalized)
        .filter(|t| terms.contains(t))
        .map(stem)
        .collect::<HashSet<_>>()
        .len()
}

impl Change {
    // A short branch must write the value it checked. Compare the actual
    // assignment target, not an "=" in a comment, comparison or string.
    fn read(node: tree_sitter::Node<'_>, source: &str) -> Option<Self> {
        let condition = node.child_by_field_name("condition")?;
        let body = node.child_by_field_name("consequence")?;
        let start = node.start_position().row + 1;
        let end = body.end_position().row + 1;
        if end > start + 4 || node.has_error() {
            return None;
        }
        let mut assignment = body;
        while assignment.named_child_count() == 1 {
            assignment = assignment.named_child(0)?;
        }
        if !matches!(
            assignment.kind(),
            "assignment_statement" | "assignment" | "assignment_expression"
        ) {
            return None;
        }
        let left = assignment.child_by_field_name("left")?;
        let lhs = left.utf8_text(source.as_bytes()).ok()?;
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        if lhs.is_empty() || !lhs.chars().all(|c| ident(c) || c == '.') {
            return None;
        }
        let guard = condition.utf8_text(source.as_bytes()).ok()?;
        // The same spelling in a string, comment or a different receiver
        // does not establish a read of the assignment target.
        if !guard.match_indices(lhs).any(|(i, _)| {
            let j = i + lhs.len();
            let part = |c| ident(c) || c == '.';
            if guard[..i].ends_with(part) || guard[j..].starts_with(part) {
                return false;
            }
            let a = condition.start_byte() + i;
            let b = condition.start_byte() + j;
            condition
                .descendant_for_byte_range(a, b)
                .is_some_and(|node| {
                    node.byte_range() == (a..b)
                        && matches!(
                            node.kind(),
                            "identifier"
                                | "selector_expression"
                                | "field_expression"
                                | "member_expression"
                                | "field_access"
                                | "attribute"
                        )
                })
        }) {
            return None;
        }
        let field = lhs.rsplit('.').next()?;
        let rhs = assignment
            .child_by_field_name("right")?
            .utf8_text(source.as_bytes())
            .ok()?;
        Some(Self {
            field: left.end_byte() - field.len()..left.end_byte(),
            member: lhs.contains('.'),
            copy: lhs != rhs
                && lhs.contains('.')
                && rhs.contains('.')
                && rhs.chars().all(|c| ident(c) || c == '.')
                && rhs.rsplit('.').next() == Some(field),
            start,
            end,
        })
    }
}

impl Layout {
    pub(super) fn focus(
        &self,
        lines: &[&str],
        terms: &HashSet<&str>,
        start: usize,
        end: usize,
    ) -> Option<(usize, usize)> {
        self.changes
            .iter()
            .filter(|c| c.start >= start && c.end <= end)
            .filter_map(|c| {
                let body = &lines[c.start - 1..c.end];
                if body.contains(&"[redacted]") {
                    return None;
                }
                let matched = support(&executable(body), terms);
                (matched >= 3).then_some((matched, std::cmp::Reverse(c.start), c.end))
            })
            .max()
            .map(|(_, start, end)| (start.0, end))
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Copy, Clone)]
enum Support {
    Copy,
    Operation,
    Name,
}

impl Change {
    fn evidence(&self, lines: &[&str], request: &Request<'_>, leading: bool) -> Option<Support> {
        if self.end > lines.len() {
            return None;
        }
        if request.names.contains(&request.source[self.field.clone()]) {
            return Some(Support::Name);
        }
        if !self.member {
            return None;
        }
        // A direct read/write in the leading file carries more weight than
        // prose about a nearby assignment. Strings cannot support this vote.
        if leading && support(&executable(&lines[self.start - 1..self.end]), request.terms) >= 2 {
            return Some(Support::Operation);
        }
        // Require an actual copy between two receivers of the same field
        // before using its adjacent comment to disambiguate an inheritance.
        if self.copy {
            let comment = lines[..self.start - 1]
                .iter()
                .rev()
                .take(2)
                .copied()
                .take_while(|l| l.trim_start().starts_with("//") || l.trim_start().starts_with('#'))
                .collect::<Vec<_>>()
                .join(" ");
            if support(&comment, request.terms) >= 2 {
                return Some(Support::Copy);
            }
        }
        None
    }
}

impl Layout {
    fn strongest<'a>(
        &'a self,
        lines: &[&str],
        request: &Request<'_>,
        leading: bool,
        scope: std::ops::RangeInclusive<usize>,
    ) -> Option<(&'a Change, Support)> {
        let mut best = None;
        let mut tied = false;
        for change in &self.changes {
            if !scope.contains(&change.start) || !scope.contains(&change.end) {
                continue;
            }
            let Some(score) = change.evidence(lines, request, leading) else {
                continue;
            };
            if best.is_none_or(|(_, old)| score > old) {
                best = Some((change, score));
                tied = false;
            } else if best.is_some_and(|(_, old)| score == old) {
                tied = true;
            }
        }
        best.filter(|_| !tied)
    }

    // Restrict the search before breaking ties. A second implementation
    // elsewhere in this file cannot hide the one returned by the wrapper.
    fn forwarded(
        index: &CodeIndex<'_>,
        primary: &ContextExcerpt,
        hash: &str,
    ) -> Result<Option<(i64, usize, usize)>> {
        let mut stmt = index.db.prepare_cached(
            "SELECT DISTINCT t.id,t.first_line,t.last_line FROM code_file f
             JOIN code_symbol s ON s.file=f.id JOIN code_call c ON c.caller=s.id
             LEFT JOIN code_symbol t ON t.id=c.target AND t.file=f.id
               AND t.kind='function' AND t.is_test=0 AND c.resolution!='heuristic'
             WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.qualified=?4
             AND s.first_line=?5 AND s.last_line=?6 AND c.line BETWEEN ?5 AND ?6
             AND c.returned=1 LIMIT 2",
        )?;
        let mut rows = stmt.query(params![
            index.project,
            primary.path,
            hash,
            primary.name,
            primary.start as i64,
            primary.end as i64
        ])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let Some(id) = row.get::<_, Option<i64>>(0)? else {
            return Ok(None);
        };
        let target = (
            id,
            row.get::<_, u32>(1)? as usize,
            row.get::<_, u32>(2)? as usize,
        );
        Ok(rows.next()?.is_none().then_some(target))
    }

    // A helper can use a field whose default is set in its caller. Require a
    // single matching dotted access, a real short-circuit assignment and a
    // resolved, later call in the same verified file. This is evidence of a
    // related default, not a claim about the runtime value of the argument.
    fn caller_default(
        &self,
        index: &CodeIndex<'_>,
        primary: &ContextExcerpt,
        lines: &[&str],
        hash: &str,
        request: &Request<'_>,
    ) -> Result<Option<ContextExcerpt>> {
        if self.defaults.is_empty() || primary.rank != 1 {
            return Ok(None);
        }
        let body = executable(&lines[primary.start - 1..primary.end]);
        let mut matches = self.defaults.iter().filter(|write| {
            let n = write.line;
            let lhs = &request.source[write.lhs.clone()];
            let Some((_, field)) = lhs.rsplit_once('.') else {
                return false;
            };
            n <= lines.len()
                && !(primary.start..=primary.end).contains(&n)
                && lines[n - 1] != "[redacted]"
                && support(field, request.terms) > 0
                && body
                    .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '$')))
                    .any(|word| word == lhs)
        });
        let Some(write) = matches.next() else {
            return Ok(None);
        };
        let n = write.line;
        if matches.next().is_some() || lines[n - 1].len() > 512 || sensitive(lines[n - 1]) {
            return Ok(None);
        }
        let mut stmt = index.db.prepare_cached(
            "SELECT s.qualified,s.first_line,s.last_line,c.line,c.col,t.first_line,t.last_line FROM code_file f
            JOIN code_symbol t ON t.file=f.id JOIN code_call c ON c.target=t.id JOIN code_symbol s ON s.id=c.caller AND s.file=f.id
            WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND t.qualified=?4 AND t.kind='function'
            AND t.first_line<=?5 AND t.last_line>=?6 AND s.kind='function' AND s.is_test=0
            AND s.id=(SELECT d.id FROM code_symbol d WHERE d.file=f.id AND d.kind='function'
              AND ?7 BETWEEN d.first_line AND d.last_line ORDER BY d.last_line-d.first_line,d.id LIMIT 1)
            AND c.line BETWEEN ?7+1 AND min(s.last_line,?8)
            AND c.resolution!='heuristic' AND c.forwarded IS NULL AND c.declared IS NULL
            ORDER BY c.line,c.col LIMIT 1",
        )?;
        let mut rows = stmt.query(params![
            index.project,
            primary.path,
            hash,
            primary.name,
            primary.start as i64,
            primary.end as i64,
            n as i64,
            write.scope_end as i64
        ])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let name: String = row.get(0)?;
        let start = row.get::<_, u32>(1)? as usize;
        let end = row.get::<_, u32>(2)? as usize;
        let line = row.get::<_, u32>(3)? as usize;
        let call = Site::Call {
            line,
            col: row.get::<_, u32>(4)? as usize,
        };
        let function = Site::Function {
            start: row.get::<_, u32>(5)? as usize,
            end: row.get::<_, u32>(6)? as usize,
        };
        if start == 0 || end > lines.len() || sensitive(&name) || lines[line - 1] == "[redacted]" {
            return Ok(None);
        }
        let Some((receiver, _)) = request.source[write.lhs.clone()].rsplit_once('.') else {
            return Ok(None);
        };
        let matches = |s: &Slot| &request.source[s.name.clone()] == receiver;
        let mut params = self
            .slots
            .iter()
            .filter(|s| s.site == function && matches(s));
        let Some(param) = params.next() else {
            return Ok(None);
        };
        if params.next().is_some()
            || !self
                .slots
                .iter()
                .any(|s| s.site == call && s.position == param.position && matches(s))
        {
            return Ok(None);
        }
        Ok(Some(ContextExcerpt {
            rank: primary.rank,
            path: primary.path.clone(),
            name,
            start: n,
            end: n,
            snippet: lines[n - 1].into(),
            omitted_ranges: gaps(start, end, 0, n, n),
        }))
    }

    // Look up only the smallest enclosing function for an unambiguous
    // write. Never follow a declaration to another file or an inferred call.
    pub(super) fn supplement(
        &self,
        index: &CodeIndex<'_>,
        primary: &ContextExcerpt,
        lines: &[&str],
        hash: &str,
        request: Request<'_>,
    ) -> Result<Option<ContextExcerpt>> {
        let declared = |field: &str| {
            request
                .definitions
                .iter()
                .any(|d| d.path == primary.path && d.name == field)
        };
        let mut scope = 1..=lines.len();
        let mut target = None;
        if request.wrapper
            && self.changes.iter().any(|c| {
                let field = &request.source[c.field.clone()];
                request.names.contains(field)
                    && search::compound_identifier(field)
                    && declared(field)
            })
        {
            let Some((id, start, end)) = Self::forwarded(index, primary, hash)? else {
                return Ok(None);
            };
            target = Some(id);
            scope = start..=end;
        }
        let Some((change, evidence)) = self.strongest(lines, &request, primary.rank == 1, scope)
        else {
            if target.is_none() {
                return self.caller_default(index, primary, lines, hash, &request);
            }
            return Ok(None);
        };
        if change.start <= primary.end && primary.start <= change.end {
            return Ok(None);
        }
        let body = &lines[change.start - 1..change.end];
        if body.contains(&"[redacted]") {
            return Ok(None);
        }
        let snippet = body.join("\n");
        if snippet.len() > 512 || sensitive(&snippet) {
            return Ok(None);
        }
        let field = &request.source[change.field.clone()];
        let declared = declared(field);
        let compound = search::compound_identifier(field);
        if evidence == Support::Name
            && change.member
            && !compound
            && !(declared && field.starts_with(char::is_uppercase))
        {
            return Ok(None);
        }
        let mut owner = index.db.prepare_cached(
            "SELECT s.id,s.qualified,s.first_line,s.last_line FROM code_file f
             JOIN code_symbol s ON s.file=f.id WHERE f.project=?1 AND f.path=?2 AND f.digest=?3
             AND s.first_line<=?4 AND s.last_line>=?5 AND s.kind='function' AND s.is_test=0
             ORDER BY s.last_line-s.first_line,s.id LIMIT 1",
        )?;
        let row = owner
            .query_row(
                params![
                    index.project,
                    primary.path,
                    hash,
                    change.start as i64,
                    change.end as i64
                ],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, u32>(2)? as usize,
                        r.get::<_, u32>(3)? as usize,
                    ))
                },
            )
            .optional()?;
        let Some((id, name, start, end)) = row else {
            return Ok(None);
        };
        if start == 0 || end > lines.len() || sensitive(&name) {
            return Ok(None);
        }
        if target.is_some_and(|callee| id != callee) {
            return Ok(None);
        }
        let (receiver, operation) = name.rsplit_once("::").unwrap_or(("", &name));
        if evidence == Support::Copy {
            // A nearby comment can describe a different operation. Require
            // the actual field declaration on this receiver to agree too.
            let mut stmt = index.db.prepare_cached(
                "SELECT d.first_line FROM code_symbol s JOIN code_symbol d ON d.file=s.file
                 WHERE s.id=?1 AND d.qualified=?2 AND d.kind='field' AND d.is_test=0 LIMIT 2",
            )?;
            let mut rows = stmt.query(params![id, format!("{receiver}::{field}")])?;
            let Some(row) = rows.next()? else {
                return Ok(None);
            };
            let n = row.get::<_, u32>(0)? as usize;
            if n == 0
                || n > lines.len()
                || rows.next()?.is_some()
                || support(&crate::navigation::code_line(lines[n - 1]), request.terms) == 0
            {
                return Ok(None);
            }
        } else if evidence == Support::Operation {
            let code = executable(body);
            if support(operation, request.terms) < 2
                && support(&format!("{operation} {code}"), request.terms)
                    <= support(&code, request.terms)
            {
                return Ok(None);
            }
        } else if evidence == Support::Name && !declared && !compound {
            // A plain local needs a relevant owner, plus a second clue
            // other than the variable itself. A receiver shared with the
            // selected method can identify the owner of an initializer.
            let owner = if primary
                .name
                .rsplit_once("::")
                .is_some_and(|(r, _)| r == receiver)
            {
                &name
            } else {
                operation
            };
            if support(owner, request.terms) == 0 {
                return Ok(None);
            }
            let text =
                search::context_concepts::code_terms(&format!("{name} {}", executable(body)));
            if !search::query_terms(&text).any(|t| {
                stem(t) != stem(field) && request.terms.iter().any(|word| stem(t) == stem(word))
            }) {
                return Ok(None);
            }
        }
        Ok(Some(ContextExcerpt {
            rank: primary.rank,
            path: primary.path.clone(),
            name,
            start: change.start,
            end: change.end,
            snippet,
            omitted_ranges: gaps(start, end, 0, change.start, change.end),
        }))
    }
}

// Cache coordinates only. Grammar, full contents and the displayed line count
// must agree. An edit cannot reuse the old cuts, even at the same path.
type Key = (tree_sitter::Language, blake3::Hash, usize);
#[derive(Default)]
struct LayoutCache {
    entries: VecDeque<(Key, Arc<Layout>)>,
    bytes: usize,
}

impl Layout {
    fn bytes(&self) -> usize {
        self.cuts.capacity() * size_of::<usize>()
            + self.changes.capacity() * size_of::<Change>()
            + self.defaults.capacity() * size_of::<DefaultWrite>()
            + self.slots.capacity() * size_of::<Slot>()
    }
}

pub(super) fn syntax_layout(path: &str, source: &str, lines: usize) -> Arc<Layout> {
    static CACHE: LazyLock<Mutex<LayoutCache>> = LazyLock::new(Mutex::default);
    const MAX_BYTES: usize = 4 * 1024 * 1024;
    let Some(lang) = crate::parse::grammar(Path::new(path)) else {
        return Arc::default();
    };
    let key = (lang, blake3::hash(source.as_bytes()), lines);
    if let Ok(cache) = CACHE.lock()
        && let Some((_, layout)) = cache.entries.iter().rev().find(|(k, _)| k == &key)
    {
        return layout.clone();
    }
    let layout = Arc::new(parse(&key.0, source, lines));
    let size = layout.bytes();
    if size > 0
        && size <= MAX_BYTES
        && let Ok(mut cache) = CACHE.lock()
        && !cache.entries.iter().any(|(k, _)| k == &key)
    {
        while cache.entries.len() >= 256 || cache.bytes + size > MAX_BYTES {
            let (_, old) = cache.entries.pop_front().unwrap();
            cache.bytes -= old.bytes();
        }
        cache.bytes += size;
        cache.entries.push_back((key, layout.clone()));
    }
    layout
}

// Count named syntax nodes split at each line boundary. The prefix sum
// makes comparisons independent of nesting depth and language keywords.
fn parse(lang: &tree_sitter::Language, source: &str, lines: usize) -> Layout {
    let mut layout = Layout::default();
    let mut parser = tree_sitter::Parser::new();
    if parser.set_language(lang).is_err() {
        return layout;
    }
    let Some(tree) = parser.parse(source, None) else {
        return layout;
    };
    let mut delta = vec![0isize; lines + 2];
    let check_slots = source.contains("??=") || source.contains("||=");
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let start = node.start_position().row;
        let end = node.end_position().row;
        if check_slots && matches!(node.kind(), "arguments" | "formal_parameters") {
            record_slots(node, &mut layout.slots);
        }
        if matches!(node.kind(), "if_statement" | "if_expression")
            && let Some(change) = Change::read(node, source)
        {
            layout.changes.push(change);
        }
        if start == end
            && node.kind() == "expression_statement"
            && !node.has_error()
            && let Some(expr) = node.named_child(0)
            && expr.kind() == "augmented_assignment_expression"
            && expr
                .child_by_field_name("operator")
                .is_some_and(|op| matches!(op.kind(), "??=" | "||="))
            && let Some(left) = expr.child_by_field_name("left")
            && left.kind() == "member_expression"
            && let Some(owner) = std::iter::successors(node.parent(), |n| n.parent())
                .find(|n| crate::parse::function_boundary(*n))
        {
            layout.defaults.push(DefaultWrite {
                line: start + 1,
                lhs: left.byte_range(),
                scope_end: owner.end_position().row + 1,
            });
        }
        if node.is_named() && start < end && end <= lines {
            delta[start + 1] += 1;
            delta[end + 1] -= 1;
        }
        if (start < end || check_slots) && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                let mut depth = 0;
                layout.cuts = delta
                    .into_iter()
                    .map(|d| {
                        depth += d;
                        depth as usize
                    })
                    .collect();
                return layout;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syntax_coordinates_are_bound_to_source_and_grammar() {
        let src = "function send(o) {\n  o.size ??= 14;\n  o.mode ||= 1;\n  o.extra += 3;\n  // o.path ??= 4;\n}";
        let layout = syntax_layout("x.js", src, 6);
        let fields = layout
            .defaults
            .iter()
            .map(|write| (write.line, &src[write.lhs.clone()]))
            .collect::<Vec<_>>();
        assert_eq!(fields, [(2, "o.size"), (3, "o.mode")]);
        let changed = src.replace("??=", " +=");
        assert_eq!(syntax_layout("x.js", &changed, 6).defaults.len(), 1);
        assert!(syntax_layout("x.rs", src, 6).defaults.is_empty());
        assert_eq!(syntax_layout("y.js", src, 6).defaults, layout.defaults);
        assert_eq!(syntax_layout("y.js", src, 7).cuts.len(), 9);
    }

    #[test]
    fn guard_reads_the_same_receiver_and_field_as_the_write() {
        for (file, code) in [
            (
                "queue.go",
                "package queue\nfunc run(p Plan) {\n if p.depth == 0 {\n  p.depth = next()\n }\n}\n",
            ),
            (
                "queue.py",
                "def run(p):\n    if p.depth is None:\n        p.depth = next()\n",
            ),
            (
                "queue.js",
                "function run(p) {\n if (!p.depth) p.depth = next();\n}\n",
            ),
            (
                "queue.rs",
                "fn run(p: &mut Plan) {\n if p.depth == 0 {\n  p.depth = next();\n }\n}\n",
            ),
        ] {
            let layout = syntax_layout(file, code, code.lines().count());
            assert_eq!(layout.changes.len(), 1, "{file}");
            let change = &layout.changes[0];
            assert_eq!(&code[change.field.clone()], "depth");
            assert!(change.member && !change.copy);
            assert_eq!(
                change.start,
                code.lines().position(|l| l.contains("if ")).unwrap() + 1
            );
            assert!(
                code.lines()
                    .nth(change.end - 1)
                    .unwrap()
                    .contains([')', '}'])
            );
        }
        for stmt in [
            "if (!s.depth) p.depth = next();",
            "if (!p.depthMax) p.depth = next();",
            "if (test('p.depth')) p.depth = next();",
            "if (ok /* p.depth */) p.depth = next();",
            "if (!p.depth) log('p.depth = next()');",
            "if (!p.depth) { p.depth = next(); log(p); }",
            "if (!p.depth) {\n\n\n\n p.depth = next();\n }",
        ] {
            let src = format!("function run(p, s) {{\n{stmt}\n}}");
            assert!(
                syntax_layout("queue.js", &src, src.lines().count())
                    .changes
                    .is_empty(),
                "{stmt}"
            );
        }
    }

    #[test]
    fn focus_requires_visible_code_and_complete_lines_inside_the_symbol() {
        let src = "function run(p) {\n if (!p.limit) p.limit = limitFromQueue();\n if (!p.mode) p.mode = 'limit from queue';\n}";
        let mut lines: Vec<_> = src.lines().collect();
        let layout = syntax_layout("queue.js", src, lines.len());
        let terms = HashSet::from(["limit", "queue", "mode", "from", "run"]);
        assert_eq!(layout.focus(&lines, &terms, 3, 4), None);
        let terms = HashSet::from(["limit", "queue", "fallback"]);
        assert_eq!(layout.focus(&lines, &terms, 1, 4), None);
        let src = src.replace("limitFromQueue", "fallbackQueueLimit");
        lines = src.lines().collect();
        let layout = syntax_layout("queue.js", &src, lines.len());
        assert_eq!(layout.focus(&lines, &terms, 1, 4), Some((2, 2)));
        lines[1] = "[redacted]";
        assert_eq!(layout.focus(&lines, &terms, 1, 4), None);
    }

    #[test]
    fn ambiguous_writes_abstain_and_duplicate_terms_are_one_clue() {
        let src = "function run(p, q) {\n if (!p.jobCount) p.jobCount = next();\n if (!q.jobCount) q.jobCount = next();\n}";
        let lines: Vec<_> = src.lines().collect();
        let layout = syntax_layout("queue.js", src, lines.len());
        let request = Request {
            source: src,
            names: &HashSet::from(["jobCount"]),
            terms: &HashSet::from(["worker", "workers"]),
            definitions: &[],
            wrapper: false,
        };
        assert_eq!(layout.changes.len(), 2);
        assert!(
            layout
                .strongest(&lines, &request, true, 1..=lines.len())
                .is_none()
        );
        assert_eq!(
            layout
                .strongest(&lines, &request, true, 3..=3)
                .unwrap()
                .0
                .start,
            3
        );
        assert_eq!(support("workers.worker", request.terms), 1);
    }

    #[test]
    fn comment_can_only_corroborate_an_actual_same_field_copy() {
        for (rhs, expected) in [
            ("parent.mode", true),
            ("parent.type", false),
            ("select()", false),
        ] {
            let src = format!(
                "function run(task) {{\n // inherit parent settings\n if (!task.mode) task.mode = {rhs};\n}}"
            );
            let lines: Vec<_> = src.lines().collect();
            let layout = syntax_layout("task.js", &src, lines.len());
            let r = Request {
                source: &src,
                names: &HashSet::new(),
                terms: &HashSet::from(["inherit", "settings"]),
                definitions: &[],
                wrapper: false,
            };
            assert_eq!(
                layout
                    .strongest(&lines, &r, true, 1..=lines.len())
                    .is_some(),
                expected,
                "{rhs}"
            );
        }
    }
}
