//! Promote compact implementation blocks and state changes with their consumers.
use super::*;

fn ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

// Trim, drop comments, and blank string contents so later scans ignore literals.
pub(crate) fn visible(line: &str) -> String {
    // Without a path, keep nested comment contents out of lexical evidence.
    visible_with_comments(line, true)
}

fn visible_with_comments(line: &str, nested: bool) -> String {
    let line = line.trim();
    if line.is_empty()
        || line.starts_with("//")
        || line.starts_with('#')
        || line.starts_with("/*")
        || line.starts_with('*')
    {
        return String::new();
    }
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '#' || ch == '/' && chars.peek() == Some(&'/') {
            break;
        }
        if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut depth = 1;
            while let Some(c) = chars.next() {
                if nested && c == '/' && chars.next_if_eq(&'*').is_some() {
                    depth += 1;
                } else if c == '*' && chars.next_if_eq(&'/').is_some() {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
            }
            out.push(' ');
            continue;
        }
        if matches!(ch, '"' | '\'' | '`') {
            while let Some(c) = chars.next() {
                if c == '\\' {
                    chars.next();
                } else if c == ch {
                    break;
                }
            }
            out.push(' ');
        } else {
            out.push(ch);
        }
    }
    out
}

fn keyword(s: &str, kw: &str) -> bool {
    s.strip_prefix(kw)
        .is_some_and(|r| r.is_empty() || !ident(r.as_bytes()[0]))
}

fn binding(s: &str) -> bool {
    [
        "let",
        "const",
        "var",
        "static",
        "type",
        "fn",
        "def",
        "function",
        "class",
        "import",
        "export",
        "from",
        "struct",
        "enum",
        "impl",
        "trait",
        "interface",
        "pub",
        "async",
    ]
    .iter()
    .any(|k| keyword(s, k))
}

fn assignment(s: &str) -> bool {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = i.checked_sub(1).map(|j| b[j]).unwrap_or(0);
                let next = b.get(i + 1).copied().unwrap_or(0);
                if !matches!(prev, b'=' | b'!' | b'<' | b'>') && next != b'=' && next != b'>' {
                    return true;
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

fn receiver_call(s: &str) -> bool {
    s.match_indices('.').any(|(i, _)| {
        let tail = &s[i + 1..];
        tail.split_once('(')
            .is_some_and(|(name, _)| !name.is_empty() && name.bytes().all(ident))
    })
}

// Treat assignments and standalone receiver calls as possible state changes.
fn mutation(s: &str) -> bool {
    !s.is_empty()
        && !binding(s)
        && (assignment(s) || (receiver_call(s) && !s.starts_with('.') && !s.contains(' ')))
}

fn guard(s: &str) -> bool {
    ["if", "while", "for"].iter().any(|k| {
        s.strip_prefix(k).is_some_and(|r| {
            r.starts_with(' ') || r.starts_with('(') || r.starts_with(':') || r.starts_with('{')
        })
    })
}

// Link a call by syntax or data flow. In particular, bare calls with no
// arguments do not become stronger evidence because of their spelling.
fn consumes(s: &str, subject: &str) -> bool {
    let Some((_, args)) = s.split_once('(') else {
        return false;
    };
    !subject.is_empty()
        && args
            .split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '.'))
            .any(|arg| arg == subject)
}

// Zero-based, inclusive. Do not chase a match into another scope or across an
// intervening operation. A guard can wrap the effect or exit early.
fn linked_end(lines: &[String], anchor: usize, path: &Path) -> usize {
    let Some(line) = lines.get(anchor) else {
        return anchor;
    };
    let visible = |line: &str| {
        use crate::lang::Family;
        let nested = line.contains("/*")
            && matches!(
                Family::of(path),
                Some(Family::Rust | Family::Kotlin | Family::Swift | Family::Scala | Family::Dart)
            );
        visible_with_comments(line, nested)
    };
    let anchor_text = visible(line);
    if !mutation(&anchor_text) {
        return anchor;
    }
    let subject = if assignment(&anchor_text) {
        anchor_text.split_once('=').map(|(lhs, _)| lhs.trim())
    } else {
        anchor_text.split_once('.').map(|(receiver, _)| receiver)
    }
    .unwrap_or_default();
    let indent = |s: &str| s.len() - s.trim_start().len();
    let base = indent(line);
    let mut in_guard = false;
    for (i, line) in lines.iter().enumerate().skip(anchor + 1).take(5) {
        let c = visible(line);
        if c.is_empty() {
            continue;
        }
        if indent(line) < base || (indent(line) > base && !in_guard) {
            break;
        }
        if in_guard && (c == "}" || c == "};") {
            in_guard = false;
            continue;
        }
        // A call used as the final expression of a braced block returns its
        // value without a return keyword. Check the boundary, not the callee.
        let tail = c.ends_with(')')
            && c.contains('(')
            && lines.get(i + 1).is_some_and(|next| {
                next.trim_start().starts_with('}') && indent(next) < indent(line)
            });
        if guard(&c) && !c.contains('}') && !consumes(&c, subject) {
            in_guard = true;
            continue;
        }
        let call = c.contains('(') && !binding(&c);
        if tail
            || keyword(&c, "return")
            || keyword(&c, "yield")
            || (receiver_call(&c) && assignment(&c) && !binding(&c))
            || (call
                && (in_guard
                    || guard(&c)
                    || consumes(&c, subject)
                    || (c.ends_with(')') && !c.contains(' '))))
        {
            return i;
        }
        if mutation(&c) || keyword(&c, "del") {
            continue;
        }
        // A standalone call may separate a mutation from a consumer.
        // Only cross it when the next statement uses the same subject.
        if call
            && lines
                .iter()
                .skip(i + 1)
                .take(anchor + 5 - i)
                .map(|next| visible(next))
                .find(|next| !next.is_empty())
                .is_some_and(|next| consumes(&next, subject))
        {
            continue;
        }
        break;
    }
    anchor
}

impl Plan {
    pub(super) fn blocks(&mut self, query: &str, cache: &Layouts) {
        let q = query.to_ascii_lowercase();
        let terms = supplement::words(&q);
        let tests = focus::test_intent(&q);
        let mut effects = HashMap::new();
        let mut guards = HashMap::new();
        let strong = self.strong_anchors(Origin::Companion, false);
        for item in &mut self.items {
            let file = &self.files[item.file];
            let lines = &file.lines;
            if item.score <= 0. || item.origin == Origin::Explicit {
                continue;
            }
            // Incidental test and document hits keep their original ranking.
            // Only implementation evidence receives additional support.
            if (!tests && supplement::test_file(&file.path))
                || !TrackedTree::supports(Path::new(&file.path))
            {
                continue;
            }
            if item.origin == Origin::Search
                && item.role == Role::Definition
                && terms.contains(&item.symbol.to_ascii_lowercase())
            {
                item.score = item.score.hypot(item.score);
            }
            if item.start != item.end {
                continue;
            }
            let n = item.start - 1;
            let linked = *effects
                .entry((item.file, n))
                .or_insert_with(|| linked_end(lines, n, Path::new(&file.path)));
            let (start, end) = if linked > n {
                (n, linked)
            } else if item.origin == Origin::Companion
                && item.role != Role::Test
                && strong.contains(Some(item.score))
            {
                // Only extend through the matching syntax node. A comment,
                // string or a neighboring statement cannot start a branch.
                let boundaries = guards
                    .entry(item.file)
                    .or_insert_with(|| structural::guard_ends(cache, file));
                let Some(&end) = boundaries.get(&item.start) else {
                    continue;
                };
                if end <= item.start || end > lines.len() {
                    continue;
                }
                (n, end - 1)
            } else {
                continue;
            };
            let body = &lines[start..=end];
            let cost = body.iter().map(|s| 1 + s.len() / 3).sum();
            if cost <= 180 {
                if linked > n {
                    item.score = item.score.hypot(item.score * item.confidence);
                }
                item.start = start + 1;
                item.end = end + 1;
                item.cost = cost;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equally_supported_guards_both_expand() {
        let src = "fn run() {\n    if left {\n        first();\n    }\n    if right {\n        second();\n    }\n}";
        let mut plan = Plan {
            head: None,
            id: String::new(),
            project: ".".into(),
            files: vec![File {
                path: "lib.rs".into(),
                hash: digest(src),
                lines: src.lines().map(str::to_owned).collect(),
            }],
            items: [2, 5]
                .map(|start| Evidence {
                    file: 0,
                    start,
                    end: start,
                    symbol: String::new(),
                    role: Role::Use,
                    origin: Origin::Companion,
                    confidence: 1.,
                    score: 100.,
                    cost: 1,
                })
                .into(),
            trace_items: vec![],
            limit: 2,
            semantic: false,
            offline: false,
        };
        plan.blocks("left right", &Layouts::default());
        assert_eq!(plan.items.iter().map(|e| e.end).collect::<Vec<_>>(), [4, 7]);
    }

    fn end(src: &str) -> usize {
        linked_end(
            &src.lines().map(str::to_owned).collect::<Vec<_>>(),
            0,
            Path::new("lib.rs"),
        )
    }

    #[test]
    fn guard_consumer_respects_the_source_comment_rules() {
        let lines =
            ["queue.push(x);", "if (ready /* files/*.js */) send(queue);"].map(String::from);
        for path in ["app.js", "app.ts", "main.go"] {
            assert_eq!(linked_end(&lines, 0, Path::new(path)), 1);
        }
        let nested = [
            "queue.push(x);",
            "if ready /* note /* x */ send(queue); */ {",
        ]
        .map(String::from);
        assert_eq!(linked_end(&nested, 0, Path::new("lib.rs")), 0);
    }
    #[test]
    fn links_state_to_effect_across_calls_and_guards() {
        assert_eq!(end("q.push(x);\nif ready(q) {\n    break;\n}"), 1);
        assert_eq!(end("q.push(x);\nrelease(g);\n// signal\n\nupdate(q);"), 4);
        assert_eq!(
            end("q.push(x);\nrelease(g);\n// signal\n\n\n\nupdate(q);"),
            0
        );
        assert_eq!(
            end(
                "node.done = true;\nnode.items = vec![];\ndrop(guard);\nwaiters.notify_all(node.done);"
            ),
            3
        );
        assert_eq!(
            end("self.queue = []\nwhile pending:\n    cb = pending.pop(0)"),
            2
        );
        assert_eq!(end("x.active = true\nif (x.ready) {\n  dispatch(x)\n}"), 2);
        assert_eq!(end("ready = True  # armed\n# wake path\nnotify()"), 2);
        assert_eq!(end("q.push(x);\nitems.clear();\ndrop(guard);\nsend(q);"), 3);
        assert_eq!(end("self.buf = []\njob = self.pending.popleft()"), 1);
        assert_eq!(end("head = 0;\nitem = queue.shift();"), 1);
        assert_eq!(end("done = true;\nif ready { wake(); }"), 1);
        assert_eq!(end("self.n = 1\nfor cb in pending:\n    cb.run_once()"), 2);
        assert_eq!(end("items.append(x)\nnotify()"), 1);
        assert_eq!(end("queue.push(x);\nsend(queue);"), 1);
    }
    #[test]
    fn links_an_unnamed_tail_expression() {
        assert_eq!(end("    state.slot = next;\n    wrap(state)\n}"), 1);
        assert_eq!(end("    state.slot = next;\n    wrap(state);\n}"), 0);
    }

    #[test]
    fn respects_scope_distance_and_local_bindings() {
        assert_eq!(end("    obj.ready = true\nnotify()"), 0);
        assert_eq!(end("let val = self.get();\nreturn val;"), 0);
        assert_eq!(end("q.push(x);\nlog_metrics();\nnotify();"), 0);
        assert_eq!(end("q.push(x);\n//1\n//2\n//3\n//4\nsend(q);"), 5);
        assert_eq!(end("q.push(x);\n//1\n//2\n//3\n//4\n//5\nsend(q);"), 0);
        assert_eq!(end("const ready = true;\nnotify();"), 0);
        assert_eq!(end("var ready = true;\nnotify();"), 0);
        assert_eq!(end("x == ready\nnotify();"), 0);
        assert_eq!(end("x === ready\nnotify();"), 0);
        assert_eq!(end("x != ready\nnotify();"), 0);
        assert_eq!(end("x <= n\nnotify();"), 0);
        assert_eq!(end("log(\"ready = true\")\nnotify();"), 0);
        assert_eq!(end("ready = true\nlog(\"notify()\")"), 0);
        assert_eq!(end("ready = true\n    notify();"), 0);
        assert_eq!(end("ready = true\nnotification();"), 0);
        assert_eq!(end("ready = true\ndispatcher();"), 0);
        assert_eq!(end("ready = true\nreturn_code();"), 0);
        assert_eq!(end("ready = true\nscheduler();"), 0);
        assert_eq!(end("ready = true\nspawned();"), 0);
        assert_eq!(end("ready = true\nwakeup();"), 0);
        assert_eq!(end("foo(bar = 1)\nnotify();"), 0);
        assert_eq!(end("function f(a = 1) {\nnotify();"), 0);
    }
}
