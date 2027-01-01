use anyhow::Result;
use memora_code::{CodeIndex, NavigationOptions, NavigationSession};
use rusqlite::Connection;
use std::{fs, process::Command};

fn repo(files: &[(&str, &str)]) -> Result<tempfile::TempDir> {
    let tmp = tempfile::tempdir()?;
    for (name, src) in files {
        fs::write(tmp.path().join(name), src)?;
    }
    for args in [&["init", "-q"][..], &["add", "-f", "."]] {
        assert!(
            Command::new("git")
                .current_dir(tmp.path())
                .args(args)
                .status()?
                .success()
        );
    }
    Ok(tmp)
}
fn opts() -> NavigationOptions {
    NavigationOptions {
        semantic: false,
        ..Default::default()
    }
}

#[test]
fn verified_handle_restores_the_guard_and_matches_the_excerpt() -> Result<()> {
    let src = format!(
        "fn render_message(plain: bool) {{\n    if plain {{ return; }}\n{}    emit_tagged_fragment();\n}}",
        "    draw();\n".repeat(48)
    );
    let tmp = repo(&[("view.rs", &src)])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let nav = session.navigate(
        index(),
        "emit_tagged_fragment",
        NavigationOptions {
            excerpt_bytes: 4096,
            ..opts()
        },
    )?;
    let e = &nav.entries[0];
    assert_eq!((e.start, e.end), (1, src.lines().count()));
    assert_eq!(e.excerpt, src);
    let page = session.read(&index(), &e.handle, 0, 8192)?;
    assert_eq!(page.text, src);
    assert!(page.next_offset.is_none());
    Ok(())
}

#[test]
fn one_sensitive_line_is_redacted_without_hiding_its_function() -> Result<()> {
    let source = concat!(
        "fn connect_remote() {\n",
        "    let socket = open_socket();\n",
        "    let password = \"password=fixture-sentinel\";\n",
        "    socket.connect();\n",
        "}\n",
    );
    let tmp = repo(&[("lib.rs", source)])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;

    let mut session = NavigationSession::default();
    let result = session.navigate(
        index(),
        "connect_remote",
        NavigationOptions {
            excerpt_bytes: 4096,
            ..opts()
        },
    )?;

    let entry = result
        .entries
        .iter()
        .find(|entry| entry.path == "lib.rs")
        .expect("sensitive line must not hide its surrounding function");
    assert!(entry.excerpt.contains("fn connect_remote()"));
    assert!(entry.excerpt.contains("socket.connect()"));
    assert!(entry.excerpt.contains("[redacted]"));
    assert!(!entry.excerpt.contains("fixture-sentinel"));
    let page = session.read(&index(), &entry.handle, 0, 4096)?;
    assert!(page.text.contains("[redacted]"));
    assert!(!page.text.contains("fixture-sentinel"));

    let context = index().context("connect_remote")?;
    let excerpt = context
        .targets
        .iter()
        .find(|excerpt| excerpt.path == "lib.rs")
        .expect("context should retain the surrounding implementation");
    assert!(excerpt.snippet.contains("fn connect_remote()"));
    assert!(excerpt.snippet.contains("socket.connect()"));
    assert!(excerpt.snippet.contains("[redacted]"));
    assert!(!excerpt.snippet.contains("fixture-sentinel"));
    Ok(())
}

#[test]
fn supplement_links_declarations_without_displacing_implementation() -> Result<()> {
    let tmp = repo(&[
        (
            "Widget.js",
            "export function configureWidget() { return 1; }",
        ),
        (
            "Widget.d.ts",
            "export declare function configureWidget(): number;",
        ),
        (
            "Widget.test.js",
            "it('checks a widget', () => expect(configureWidget()).toBe(1));",
        ),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let q = "Fix configureWidget failing tests in Widget.test.js";
    let base = session.navigate(
        index(),
        q,
        NavigationOptions {
            supplement: false,
            ..opts()
        },
    )?;
    let nav = session.navigate(index(), q, opts())?;
    assert_eq!(base.entries[0].path, nav.entries[0].path);
    for file in ["Widget.js", "Widget.d.ts", "Widget.test.js"] {
        let entry = nav
            .entries
            .iter()
            .find(|e| e.path == file)
            .unwrap_or_else(|| panic!("{}", serde_json::to_string(&nav).unwrap()));
        let page = session.read(&index(), &entry.handle, 0, 8192)?;
        assert!(page.text.contains("configureWidget"));
    }
    Ok(())
}

#[test]
fn scoped_utf8_read_and_invalidation() -> Result<()> {
    let tmp = repo(&[(
        "lib.rs",
        "fn refund() {\n  println!(\"还款\");\n}\nfn other() {}",
    )])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let nav = session.navigate(
        index(),
        "refund",
        NavigationOptions {
            inspect: vec!["lib.rs".into(), "untracked.rs".into()],
            ..opts()
        },
    )?;
    let value = serde_json::to_value(&nav)?;
    assert_eq!(value["diagnostics"][0]["stage"], "navigation");
    assert_eq!(value["diagnostics"][0]["best_symbol_rank"], 1);
    assert_eq!(
        value["diagnostics"][1]["stage"],
        "not_visible_or_unsupported"
    );
    let entry = &nav.entries[0];
    assert!(entry.excerpt.is_empty() && !entry.outline.is_empty());
    let mut body = String::new();
    let mut cursor = Some(0);
    while let Some(i) = cursor {
        let slice = session.read(&index(), &entry.handle, i, 4)?;
        assert_eq!(slice.page_start, entry.start + body.matches('\n').count());
        body += &slice.text;
        cursor = slice.next_offset;
    }
    assert!(body.contains("还款") && body.contains('\n'));
    assert!(
        NavigationSession::default()
            .read(&index(), &entry.handle, 0, 512)
            .is_err()
    );
    let other = repo(&[("lib.rs", "fn refund() {}")])?;
    assert!(
        session
            .read(
                &CodeIndex::new(&db, other.path().canonicalize()?.to_str().unwrap()),
                &entry.handle,
                0,
                512
            )
            .is_err()
    );
    fs::write(path.join(".gitignore"), "lib.rs\n")?;
    assert!(session.read(&index(), &entry.handle, 0, 512).is_err());
    fs::remove_file(path.join(".gitignore"))?;
    fs::write(path.join("lib.rs"), "fn refund() { changed(); }")?;
    assert!(session.read(&index(), &entry.handle, 0, 512).is_err());
    Ok(())
}

#[test]
fn text_only_is_bounded_and_rechecks_visibility() -> Result<()> {
    let tmp = repo(&[
        ("package.json", "{ \"app\": \"refund_widget\" }"),
        ("form.html", "<form>refund_widget</form>"),
        ("unsafe.json", "{\"password\":\"refund_widget\"}"),
        ("Makefile", "build: refund_widget"),
        ("blocked.html", "refund_widget"),
        (".gitignore", "blocked.html"),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    fs::write(path.join("untracked.json"), "refund_widget")?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    let mut session = NavigationSession::default();
    let nav = session.navigate(
        index(),
        "refund_widget",
        NavigationOptions {
            excerpt_bytes: 50,
            ..opts()
        },
    )?;
    let names = nav
        .entries
        .iter()
        .map(|e| e.path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, ["Makefile", "form.html", "package.json"]);
    assert!(nav.entries.iter().map(|e| e.excerpt.len()).sum::<usize>() <= 50);
    let narrow = session.navigate(
        index(),
        "refund_widget",
        NavigationOptions {
            budget_bytes: 512,
            excerpt_bytes: 500,
            ..opts()
        },
    )?;
    assert!(serde_json::to_vec(&narrow)?.len() <= 512 && narrow.omitted > 0);
    assert!(
        session
            .navigate(
                index(),
                "refund_widget",
                NavigationOptions {
                    supplement: false,
                    ..opts()
                }
            )?
            .entries
            .is_empty()
    );
    assert!(session.navigate(index(), "password=xyz", opts()).is_err());
    Ok(())
}

#[test]
fn graph_supplement_reaches_a_missing_callee_without_changing_first_hit() -> Result<()> {
    let tmp = repo(&[
        (
            "lib.rs",
            "mod ledger;\nfn issue_credit() { ledger::persist(); }",
        ),
        ("ledger.rs", "pub fn persist() {}"),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap()).with_expansion(false);
    index().refresh()?;
    let mut session = NavigationSession::default();
    let base = session.navigate(
        index(),
        "issue_credit",
        NavigationOptions {
            supplement: false,
            ..opts()
        },
    )?;
    let nav = session.navigate(index(), "issue_credit", opts())?;
    assert_eq!(base.entries[0].path, nav.entries[0].path);
    assert!(
        nav.entries
            .iter()
            .any(|e| e.path == "ledger.rs" && e.via.starts_with("CALLS")),
        "{}",
        serde_json::to_string(&nav)?
    );
    Ok(())
}

#[test]
fn outlines_and_diagnostics_do_not_change_ranking() -> Result<()> {
    let tmp = repo(&[
        (
            "notify.py",
            "def send_notice(recipient):\n    return recipient\n",
        ),
        (
            "notify.ts",
            "export function send_notice(recipient: string) { return recipient; }",
        ),
        (
            "notify.go",
            "package notify\nfunc send_notice(recipient string) string { return recipient }",
        ),
        (
            "notify.rs",
            "fn send_notice(recipient: String) -> String { recipient }",
        ),
    ])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let first = session.navigate(index(), "send_notice", opts())?;
    assert_eq!(first.entries.len(), 4);
    for e in &first.entries {
        let outline = serde_json::to_string(&e.outline)?;
        assert!(outline.contains("recipient"), "{outline}");
    }
    let trace = session.navigate(
        index(),
        "send_notice",
        NavigationOptions {
            inspect: vec!["notify.go".into(), "notify.py".into()],
            ..opts()
        },
    )?;
    assert_eq!(
        serde_json::to_value(&first.entries)?,
        serde_json::to_value(&trace.entries)?
    );
    let small = session.navigate(
        index(),
        "send_notice",
        NavigationOptions {
            budget_bytes: 512,
            inspect: vec![
                "notify.go".into(),
                "notify.py".into(),
                "notify.ts".into(),
                "notify.rs".into(),
            ],
            ..opts()
        },
    )?;
    assert!(serde_json::to_string(&small.diagnostics)?.contains("\"budget\""));
    Ok(())
}

#[test]
fn bounded_scan_prioritizes_named_files_and_rejects_symlinks() -> Result<()> {
    let tmp = repo(&[("Makefile", "all: ship_artifact")])?;
    let path = tmp.path().canonicalize()?;
    for i in 0..40 {
        fs::write(path.join(format!("data{i}.json")), "{\"ship_artifact\":1}")?;
    }
    fs::write(path.join("widget.html"), "<a>ship_artifact</a>")?;
    assert!(
        Command::new("git")
            .current_dir(&path)
            .args(["add", "."])
            .status()?
            .success()
    );
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    let mut session = NavigationSession::default();
    let nav = session.navigate(index(), "widget.html", opts())?;
    assert_eq!(nav.entries[0].path, "widget.html");
    assert_eq!(nav.scanned_text_files, 32);
    assert!(nav.text_scan_limited);
    #[cfg(unix)]
    {
        fs::remove_file(path.join("widget.html"))?;
        std::os::unix::fs::symlink(path.join("Makefile"), path.join("widget.html"))?;
        assert!(
            session
                .read(&index(), &nav.entries[0].handle, 0, 4096)
                .is_err()
        );
        assert!(
            session
                .navigate(index(), "widget.html", opts())?
                .entries
                .iter()
                .all(|e| e.path != "widget.html")
        );
    }
    Ok(())
}

#[test]
fn a_single_file_can_use_spare_outline_budget() -> Result<()> {
    let tmp = repo(&[(
        "billing.ts",
        "export function issueCredit() {}\nexport function refund() {}\nexport function charge() {}\nexport function cancel() {}\nexport function settle() {}\nexport function verify() {}",
    )])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let nav = NavigationSession::default().navigate(
        index(),
        "issueCredit",
        NavigationOptions {
            limit: 24,
            budget_bytes: 2048,
            ..opts()
        },
    )?;
    assert_eq!(nav.entries.len(), 1);
    assert_eq!(nav.entries[0].outline.len(), 6);
    assert!(serde_json::to_vec(&nav)?.len() <= 2048);
    Ok(())
}

#[test]
fn late_match_preserves_function_entry_without_moving_the_snippet() -> Result<()> {
    let src = format!(
        "fn transform(n: usize) {{\n    assert!(n > 0);\n{}    emit_unique_receipt();\n}}",
        "    consume(n);\n".repeat(150)
    );
    let tmp = repo(&[("lib.rs", &src)])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let result = index().search("emit_unique_receipt", 4, false, &[])?;
    let hit = result
        .hits
        .iter()
        .find(|h| h.location.name == "transform")
        .unwrap();
    assert!(hit.snippet_start > 4 && hit.snippet.contains("emit_unique_receipt"));
    assert_eq!(hit.opening_lines, src.lines().take(4).collect::<Vec<_>>());
    let direct = index().search("transform", 1, false, &[])?;
    assert!(direct.hits[0].opening_lines.is_empty());
    Ok(())
}

use memora_code::{Budget, Compact};
use std::collections::BTreeSet;

fn coordinates(page: &Compact) -> BTreeSet<(String, usize)> {
    let mut seen = BTreeSet::new();
    for entry in &page.entries {
        for r in &entry.ranges {
            assert_eq!(r.end - r.start + 1, r.text.split('\n').count());
            for n in r.start..=r.end {
                assert!(seen.insert((entry.path.clone(), n)))
            }
        }
    }
    seen
}

#[test]
fn compact_ranges_survive_larger_budgets_and_expand_without_replay() -> Result<()> {
    let src = (0..32)
        .map(|n| {
            format!(
                "fn charge_receipt_{n}() {{\n{}\n}}\n",
                (0..12)
                    .map(|j| format!("    println!(\"中文\\n\\\"{n}-{j}\\\"\");"))
                    .collect::<Vec<_>>()
                    .join("\n")
            )
        })
        .collect::<String>();
    let tmp = repo(&[
        ("receipt.rs", &src),
        ("hidden.rs", "fn charge_receipt_hidden() {}"),
        (".gitignore", "hidden.rs"),
    ])?;
    let root = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, root.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let mut earlier = BTreeSet::new();
    let mut first = None;
    for cap in [512, 2048, 4096, 8192] {
        let page = session.compact(
            index(),
            "charge receipt",
            opts(),
            Budget::new(Some(cap), None)?,
        )?;
        let bytes = serde_json::to_string(&page)?;
        assert!(
            tiktoken_rs::cl100k_base_singleton()
                .encode_ordinary(&bytes)
                .len()
                <= cap
        );
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].path, "receipt.rs");
        for r in &page.entries[0].ranges {
            assert_eq!(session.read(&index(), &r.handle, 0, 65536)?.text, r.text);
            assert_eq!(
                r.text,
                src.lines()
                    .skip(r.start - 1)
                    .take(r.end - r.start + 1)
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        let now = coordinates(&page);
        assert!(earlier.is_subset(&now));
        earlier = now;
        if cap == 512 {
            first = Some(page)
        }
        if cap == 8192 {
            assert!(bytes.len() > 8192, "unexpected byte cap: {}", bytes.len())
        }
    }
    let page = first.unwrap();
    let budget = || Budget::new(Some(1024), Some(1400));
    let more = session.additional(&index(), &page.context_id, budget()?)?;
    assert!(serde_json::to_vec(&more)?.len() <= 1400);
    assert!(!more.entries.is_empty() && coordinates(&page).is_disjoint(&coordinates(&more)));
    let again = session.additional(&index(), &page.context_id, budget()?)?;
    assert!(coordinates(&more).is_disjoint(&coordinates(&again)));
    let other = repo(&[("receipt.rs", &src)])?;
    let path = other.path().canonicalize()?;
    let other_index = CodeIndex::new(&db, path.to_str().unwrap());
    assert!(
        session
            .additional(&other_index, &page.context_id, budget()?)
            .is_err()
    );
    assert!(
        NavigationSession::default()
            .additional(&index(), &page.context_id, budget()?)
            .is_err()
    );
    fs::write(root.join("receipt.rs"), "fn changed() {}")?;
    assert!(
        session
            .additional(&index(), &page.context_id, budget()?)
            .is_err()
    );
    Ok(())
}

#[test]
fn explicit_compact_files_recheck_visibility_and_cursor_eviction() -> Result<()> {
    let tmp = repo(&[
        ("widget.json", "{\"widget\":true}"),
        ("private.json", "{\"password\":\"widget\"}"),
        (".gitignore", ""),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    let mut session = NavigationSession::default();
    let mut ids = vec![];
    for _ in 0..17 {
        let page = session.compact(
            index(),
            "widget.json private.json",
            opts(),
            Budget::new(Some(512), None)?,
        )?;
        assert_eq!(page.entries.len(), 1);
        assert_eq!(page.entries[0].path, "widget.json");
        ids.push(page.context_id);
    }
    assert!(
        session
            .additional(&index(), &ids[0], Budget::new(Some(512), None)?)
            .is_err()
    );
    fs::write(path.join(".gitignore"), "widget.json\n")?;
    assert!(
        session
            .additional(&index(), &ids[16], Budget::new(Some(512), None)?)
            .is_err()
    );
    assert!(Budget::new(Some(0), None).is_err());
    assert!(Budget::new(Some(8192), Some(511)).is_err());
    Ok(())
}

#[test]
fn mixed_language_guard_rechecks_source_before_read() -> Result<()> {
    let tmp = repo(&[(
        "worker.py",
        "def apply(record):\n    if record.verify_code:\n        raise ValueError()\n",
    )])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let query = "何时启用 verify_code 标志？";
    let nav = session.navigate(index(), query, opts())?;
    let entry = &nav.entries[0];
    assert!(
        session
            .read(&index(), &entry.handle, 0, 8192)?
            .text
            .contains("if record.verify_code")
    );
    fs::write(
        path.join("worker.py"),
        "def apply(record):\n    if record.verify_code:\n        password='hidden'\n",
    )?;
    assert!(session.read(&index(), &entry.handle, 0, 8192).is_err());
    assert!(session.navigate(index(), query, opts())?.entries.is_empty());
    Ok(())
}

#[test]
fn compact_repair_finds_a_distant_predicate_and_rechecks_the_source() -> Result<()> {
    let src = format!(
        "def apply_quota(request):\n{}    if request.used >= request.limit:\n        return False\n    return True\n",
        "    audit(request)\n".repeat(96)
    );
    let tmp = repo(&[("quota.py", &src)])?;
    let root = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, root.to_str().unwrap());
    index().refresh()?;
    let mut session = NavigationSession::default();
    let query = "Fix apply_quota >= comparison";
    let page = session.compact(index(), query, opts(), Budget::new(Some(256), None)?)?;
    let guard = page
        .entries
        .iter()
        .flat_map(|entry| &entry.ranges)
        .find(|r| r.text.contains("if request.used >= request.limit:"))
        .expect("the comparison should survive a small token budget");
    assert!(guard.start <= 98 && guard.end >= 98);
    assert_eq!(
        session.read(&index(), &guard.handle, 0, 4096)?.text,
        guard.text
    );
    fs::write(
        root.join("quota.py"),
        "def replacement():\n    return True\n",
    )?;
    assert!(session.read(&index(), &guard.handle, 0, 4096).is_err());
    let fresh = session.compact(index(), query, opts(), Budget::new(Some(256), None)?)?;
    assert!(!serde_json::to_string(&fresh)?.contains("request.used"));
    Ok(())
}

#[test]
fn issue_tail_names_a_type_reached_through_a_local_helper() -> Result<()> {
    let app = format!(
        "from policy import QuotaPolicy\nfrom trace import trace_payload\n\ndef submit_payment(order):\n    trace_payload(order)\n    return process(order)\n\ndef process(order):\n{}    return QuotaPolicy().authorize_charge(order)\n",
        "    trace_payload(order)\n".repeat(36)
    );
    let policy = format!(
        "class QuotaPolicy:\n    def authorize_charge(self, order):\n        return self.permits(order)\n\n    def permits(self, order):\n{}        return order.balance > 0\n",
        "        audit(order)\n".repeat(32)
    );
    let tmp = repo(&[
        ("app.py", &app),
        ("trace.py", "def trace_payload(order):\n    print(order)\n"),
        ("policy.py", &policy),
    ])?;
    let root = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, root.to_str().unwrap());
    index().refresh()?;
    assert!(
        db.query_row(
            "SELECT count(*) FROM code_call WHERE name='trace_payload' AND target IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )? > 32
    );
    let query = format!(
        "Fix submit_payment(order) failure\n{}\nSuspect QuotaPolicy.",
        "verbose reproduction ".repeat(40)
    );
    let mut session = NavigationSession::default();
    let options = || NavigationOptions { limit: 2, ..opts() };
    let page = session.compact(index(), &query, options(), Budget::new(Some(1024), None)?)?;
    let text = serde_json::to_string(&page)?;
    assert!(
        text.contains("submit_payment")
            && text.contains("authorize_charge")
            && text.contains("order.balance"),
        "{text}"
    );
    assert_eq!(page.entries.len(), 2);
    assert!(
        tiktoken_rs::cl100k_base_singleton()
            .encode_ordinary(&text)
            .len()
            <= 1024
    );
    let entry = page.entries.iter().find(|e| e.path == "policy.py").unwrap();
    // A partial match must not displace the first direct dependency.
    let other = session.compact(
        index(),
        &query.replace("QuotaPolicy", "QuotaPolicyFactory"),
        options(),
        Budget::new(Some(1024), None)?,
    )?;
    assert!(other.entries.iter().any(|e| e.path == "trace.py"));
    let single = session.compact(
        index(),
        &query,
        NavigationOptions { limit: 1, ..opts() },
        Budget::new(Some(1024), None)?,
    )?;
    assert_eq!(single.entries[0].path, "app.py");
    // Keep the name and definition but remove the resolved edge.
    db.execute_batch(
        "SAVEPOINT disconnect; UPDATE code_call SET target=NULL WHERE name='authorize_charge'",
    )?;
    let disconnected =
        session.compact(index(), &query, options(), Budget::new(Some(1024), None)?)?;
    assert!(disconnected.entries.iter().any(|e| e.path == "trace.py"));
    db.execute_batch("ROLLBACK TO disconnect; RELEASE disconnect")?;
    fs::write(root.join("policy.py"), policy.replace("balance", "changed"))?;
    assert!(
        session
            .read(&index(), &entry.ranges[0].handle, 0, 4096)
            .is_err()
    );
    let stale = session.compact(index(), &query, options(), Budget::new(Some(1024), None)?)?;
    assert!(!stale.entries.iter().any(|e| e.path == "policy.py"));
    Ok(())
}

#[test]
fn named_rust_dependency_can_have_a_separate_impl() -> Result<()> {
    let tmp = repo(&[
        (
            "lib.rs",
            "mod policy;\nmod trace;\nuse policy::QuotaPolicy;\nuse trace::trace_payload;\nfn submit_payment(n: i32) -> bool {\n    trace_payload(n);\n    QuotaPolicy::authorize_charge(n)\n}\n",
        ),
        (
            "trace.rs",
            "pub fn trace_payload(n: i32) { println!(\"{n}\"); }\n",
        ),
        (
            "policy.rs",
            "pub struct QuotaPolicy;\n\nimpl QuotaPolicy {\n    pub fn authorize_charge(n: i32) -> bool {\n        n > 0\n    }\n}\n",
        ),
    ])?;
    let root = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, root.to_str().unwrap());
    index().refresh()?;
    assert!(db.query_row("SELECT EXISTS(SELECT 1 FROM code_call c JOIN code_symbol s ON c.target=s.id WHERE s.qualified='QuotaPolicy::authorize_charge')", [], |r| r.get::<_, bool>(0))?);
    let query = format!(
        "Fix submit_payment(n) failure\n{}\nSuspect QuotaPolicy.",
        "verbose reproduction ".repeat(40)
    );
    let page = NavigationSession::default().compact(
        index(),
        &query,
        NavigationOptions { limit: 2, ..opts() },
        Budget::new(Some(1024), None)?,
    )?;
    let text = serde_json::to_string(&page)?;
    assert!(
        text.contains("struct QuotaPolicy") && text.contains("n > 0"),
        "{text}"
    );
    Ok(())
}

#[test]
fn scope_choices_are_shared_by_search_and_navigation() -> Result<()> {
    let tmp = repo(&[
        (
            "io.py",
            "class Disk:\n    def drain(self):\n        return self.buffer\nclass Remote:\n    async def drain(self):\n        return await self.fetch()\n",
        ),
        (
            "paths.rs",
            "#[cfg(unix)]\npub fn clean_path() { native(); }\n#[cfg(not(unix))]\npub fn clean_path() { convert(); }\n",
        ),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    for (q, name, start) in [
        (
            "Where does Remote.drain run? Exclude Disk.drain.",
            "Remote::drain",
            5,
        ),
        ("查找 Disk.drain，不要 Remote.drain。", "Disk::drain", 2),
        ("async drain implementation", "Remote::drain", 5),
        ("同步 drain 实现", "Disk::drain", 2),
        ("non-Unix clean_path", "clean_path", 4),
        ("非 Unix 平台 clean_path", "clean_path", 4),
        ("Unix clean_path", "clean_path", 2),
    ] {
        let result = index().search(q, 8, false, &[])?;
        let first = &result.hits[0].location;
        assert_eq!((first.name.as_str(), first.start), (name, start), "{q}");
        let other = if start == 2 {
            "Remote::drain"
        } else {
            "Disk::drain"
        };
        if q.contains('.') {
            assert!(!result.hits.iter().any(|h| h.location.name == other), "{q}");
            let expanded = index().search_bilingual(q, 8, false)?;
            assert_eq!(expanded.hits[0].location.name, name);
            assert!(!expanded.hits.iter().any(|h| h.location.name == other));
        }
    }
    Ok(())
}

#[test]
fn compact_evidence_includes_disjoint_verified_windows_within_budget() -> Result<()> {
    let source = format!(
        "fn resume_delivery() {{\n    deliver();\n}}\n{}fn can_retry() {{\n    let password = \"password=fixture-sentinel\";\n    if resume && delivery {{ retry(); }}\n}}\n",
        "// unrelated padding\n".repeat(90)
    );
    let tmp = repo(&[("worker.rs", &source)])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let default = index().context("resume_delivery")?;
    assert!(
        !default
            .targets
            .iter()
            .any(|e| e.snippet.contains("retry();"))
    );
    for bytes in [1024, 8192, 24576] {
        let ctx = index().context_with_budget("resume_delivery", bytes)?;
        assert!(
            ctx.targets
                .iter()
                .any(|e| e.snippet.contains("fn resume_delivery"))
        );
        assert!(ctx.targets.iter().any(|e| e.snippet.contains("retry();")));
        let mut used = 0;
        let mut lines = std::collections::HashSet::new();
        for e in ctx
            .targets
            .iter()
            .chain(&ctx.related_definitions)
            .chain(&ctx.relevant_tests)
        {
            assert!(!e.snippet.contains("fixture-sentinel"));
            for (n, line) in e.snippet.lines().enumerate() {
                assert!(lines.insert(e.start + n));
                assert!(line == "[redacted]" || Some(line) == source.lines().nth(e.start + n - 1));
            }
            assert_eq!(e.snippet.lines().count(), e.end - e.start + 1);
            used += e.snippet.len();
        }
        assert!(used <= bytes);
    }
    fs::write(
        path.join("worker.rs"),
        "fn resume_delivery() { changed(); }",
    )?;
    let stale = index().context_with_budget("resume_delivery", 8192)?;
    assert!(!stale.targets.iter().any(|e| e.snippet.contains("retry();")));
    Ok(())
}

#[test]
fn compact_file_ranking_keeps_distinct_evidence_and_checks_visibility() -> Result<()> {
    let impl_src = format!(
        "pub fn apply() {{\n{}    let password = \"password=fixture-sentinel\";\n    if invoice && pending {{ refund(); }}\n}}\n",
        "    // padding\n".repeat(260)
    );
    let tmp = repo(&[
        ("invoice_refund.rs", &impl_src),
        ("a.rs", "fn invoice() { emit(); }"),
        ("b.rs", "fn pending() { persist(); }"),
        ("c.rs", "fn refund() { send(); }"),
        ("d.rs", "fn refund_status() { show(); }"),
        ("e.rs", "fn pending_invoice() { sync(); }"),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let query = "invoice pending refund";
    let ctx = index().context(query)?;
    let files = ctx
        .targets
        .iter()
        .map(|x| &x.path)
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(files.len(), 4);
    let excerpt = ctx
        .targets
        .iter()
        .find(|x| x.path == "invoice_refund.rs")
        .unwrap();
    assert!(!excerpt.snippet.contains("fixture-sentinel"));
    assert!(excerpt.snippet.contains("if invoice && pending"));
    for (n, line) in excerpt.snippet.lines().enumerate() {
        assert!(line == "[redacted]" || Some(line) == impl_src.lines().nth(excerpt.start + n - 1));
    }
    fs::write(
        path.join("invoice_refund.rs"),
        "fn pending() { changed(); }",
    )?;
    let stale = index().context(query)?;
    assert!(!stale.targets.iter().any(|x| x.path == "invoice_refund.rs"));
    Ok(())
}

#[test]
fn compact_prose_preserves_execution_and_platform_scope() -> Result<()> {
    // Larger than a single excerpt so returning the whole file cannot mask
    // selection of the wrong declaration.
    let io = format!(
        "class Disk:\n    def flush(self):\n        return self.buffer\nclass Remote:\n    async def flush(self):\n        return await self.fetch()\n{}",
        "# padding\n".repeat(500)
    );
    let paths = format!(
        "#[cfg(unix)]\npub fn clean_path() {{ native(); }}\n#[cfg(not(unix))]\npub fn clean_path() {{ convert(); }}\n{}",
        "// padding\n".repeat(500)
    );
    let tmp = repo(&[("io.py", &io), ("paths.rs", &paths)])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    for (query, name, start) in [
        ("Find asynchronous flush implementation", "Remote::flush", 5),
        ("Find synchronous flush implementation", "Disk::flush", 2),
        ("non-Unix clean_path", "clean_path", 4),
        ("Unix clean_path", "clean_path", 2),
    ] {
        let ctx = index().context(query)?;
        let target = &ctx.targets[0];
        assert_eq!(
            (target.name.as_str(), target.start),
            (name, start),
            "{query}: {ctx:?}"
        );
    }
    Ok(())
}

#[test]
fn compact_translated_types_and_stale_implementations() -> Result<()> {
    let tmp = repo(&[
        (
            "settings.rs",
            "pub struct CacheConfiguration { pub size: usize }",
        ),
        ("worker.rs", "pub fn wait_execution() { run(); }"),
    ])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let ctx = index().context("缓存配置")?;
    assert!(
        ctx.targets.iter().any(|t| t.name == "CacheConfiguration"),
        "{ctx:?}"
    );
    let crowded = repo(&[
        (
            "config.rs",
            "pub struct CacheConfiguration {\n    pub size: usize,\n}\npub enum CachePolicy {\n    Lru,\n}\npub const CACHE_LIMIT: usize = 8;\n",
        ),
        ("a.rs", "pub fn cache_one() { let _ = \"cache\"; }\n"),
        ("b.rs", "pub fn cache_two() { let _ = \"cache\"; }\n"),
        ("c.rs", "pub fn cache_three() { let _ = \"cache\"; }\n"),
        ("d.rs", "pub fn cache_four() { let _ = \"cache\"; }\n"),
        ("e.rs", "pub fn cache_five() { let _ = \"cache\"; }\n"),
    ])?;
    let crowded_path = crowded.path().canonicalize()?;
    let crowded_db = Connection::open_in_memory()?;
    let crowded_index = CodeIndex::new(&crowded_db, crowded_path.to_str().unwrap());
    crowded_index.refresh()?;
    let crowded_ctx = crowded_index.context("缓存配置")?;
    assert!(
        crowded_ctx.targets.iter().any(|t| t.path == "config.rs"),
        "{crowded_ctx:?}"
    );
    let body = repo(&[
        (
            "cache_configuration_one.rs",
            "pub fn cache_configuration_one() {}\n",
        ),
        (
            "cache_configuration_two.rs",
            "pub fn cache_configuration_two() {}\n",
        ),
        (
            "cache_configuration_three.rs",
            "pub fn cache_configuration_three() {}\n",
        ),
        (
            "worker.rs",
            "pub fn apply() {\n    let cache = 1;\n    let configuration = cache;\n    let _ = configuration;\n}\n",
        ),
        (
            "settings.rs",
            "pub struct CacheConfiguration {\n    pub size: usize,\n}\n",
        ),
    ])?;
    let body_path = body.path().canonicalize()?;
    let body_db = Connection::open_in_memory()?;
    let body_index = CodeIndex::new(&body_db, body_path.to_str().unwrap());
    body_index.refresh()?;
    let body_ctx = body_index.context("缓存配置")?;
    assert!(
        body_ctx.targets.iter().any(|t| t.path == "worker.rs"),
        "{body_ctx:?}"
    );
    assert!(
        !body_ctx.targets.iter().any(|t| t.path == "settings.rs"),
        "{body_ctx:?}"
    );
    let mixed = repo(&[
        (
            "cache_one.rs",
            "pub fn cache_one() { let _ = \"cache\"; }\n",
        ),
        (
            "cache_two.rs",
            "pub fn cache_two() { let _ = \"cache\"; }\n",
        ),
        (
            "cache_three.rs",
            "pub fn cache_three() { let _ = \"cache\"; }\n",
        ),
        (
            "cache_four.rs",
            "pub fn cache_four() { let _ = \"cache\"; }\n",
        ),
        (
            "mixed.rs",
            "pub fn helper() { let _ = \"cache\"; }\npub struct CacheConfiguration {\n    pub size: usize,\n}\n",
        ),
    ])?;
    let mixed_path = mixed.path().canonicalize()?;
    let mixed_db = Connection::open_in_memory()?;
    let mixed_index = CodeIndex::new(&mixed_db, mixed_path.to_str().unwrap());
    mixed_index.refresh()?;
    let mixed_ctx = mixed_index.context("缓存配置")?;
    let mixed_target = mixed_ctx
        .targets
        .iter()
        .find(|t| t.path == "mixed.rs")
        .unwrap_or_else(|| panic!("{mixed_ctx:?}"));
    assert_eq!(mixed_target.name, "CacheConfiguration", "{mixed_ctx:?}");
    assert!(
        mixed_target.snippet.contains("struct CacheConfiguration"),
        "{mixed_ctx:?}"
    );
    let ctx = index().context("等待执行")?;
    assert!(ctx.targets.iter().any(|t| t.path == "worker.rs"), "{ctx:?}");
    fs::write(path.join("worker.rs"), "fn changed() {}")?;
    let stale = index().context("等待执行")?;
    assert_eq!(stale.stale, ["worker.rs"]);
    assert!(!stale.targets.iter().any(|t| t.path == "worker.rs"));
    Ok(())
}

#[test]
fn compact_ranking_follows_renamed_evidence_across_files() -> Result<()> {
    // Swap the paths as well as the vocabulary. Neither the file name nor
    // a familiar API spelling should determine which function wins.
    let tmp = repo(&[("alpha.rs", ""), ("omega.rs", "")])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    for (target, other, [a, b, c]) in [
        ("omega.rs", "alpha.rs", ["virel", "kavos", "zulen"]),
        ("alpha.rs", "omega.rs", ["lurox", "femak", "siven"]),
    ] {
        let body = format!("fn apply() {{ {a}({b}, {c}); }}");
        fs::write(path.join(target), &body)?;
        fs::write(
            path.join(other),
            format!("fn apply() {{ {a}({b}, data); }}"),
        )?;
        index().refresh()?;
        let ctx = index().context(&format!("{a} {b} {c}"))?;
        assert_eq!(ctx.targets[0].path, target, "{ctx:?}");
        assert_eq!(ctx.targets[0].snippet, body);
    }
    Ok(())
}

#[test]
fn compact_statements_use_spare_bytes_without_repeating_source() -> Result<()> {
    let source = ["prepare", "validate", "publish", "settle"].map(|name| {
        format!("fn {name}_parcel_status() {{\n    if parcel.pending {{\n        send(status);\n    }}\n}}")
    }).join(&format!("\n{}", "// unrelated material\n".repeat(180)));
    let tmp = repo(&[("work.rs", &source)])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let q = "locate pending parcel status";
    for (ctx, limit) in [
        (index().context(q)?, 8192),
        (index().context_with_budget(q, 1024)?, 1024),
    ] {
        let mut seen = std::collections::HashSet::new();
        let mut bytes = 0;
        let mut branches = 0;
        for e in ctx.targets.iter().chain(&ctx.related_definitions) {
            assert_eq!(e.path, "work.rs");
            assert_eq!(e.snippet.split('\n').count(), e.end - e.start + 1);
            bytes += e.snippet.len();
            for (n, line) in e.snippet.split('\n').enumerate() {
                assert!(seen.insert(e.start + n));
                assert_eq!(source.lines().nth(e.start + n - 1), Some(line));
                branches += usize::from(line.contains("send(status)"));
            }
        }
        assert!(bytes <= limit);
        if limit == 8192 {
            assert!(branches >= 3, "{ctx:?}");
        }
    }
    Ok(())
}

#[test]
fn compact_quantity_uses_real_operators_and_current_project_source() -> Result<()> {
    let padding = "    read_more();\n".repeat(210);
    let guard = "    if payload.len() > 48 << 10 { abort(); }";
    let src = format!("fn receive_frame() {{\n{padding}{guard}\n{padding}}}\n");
    let tmp = repo(&[
        ("wire.rs", &src),
        ("cache.rs", "fn check_payload_limit() { read(48 + 1024); }"),
        ("chunks.rs", "fn payload_size() { read(48 * 1024 * 1024); }"),
        (
            "fake.rs",
            "fn payload_limit() { log(\"payload limit 48 * 1024\"); }",
        ),
        (
            "demo.rs",
            "fn check_payload_limit() {\n    /* example\n    let payload_limit = 48 * 1024;\n    */\n    read(128);\n}",
        ),
        (
            "grouped.rs",
            "fn payload_limit() { let payload_limit = (48 << 10) - 1; }",
        ),
        ("other.rs", "fn payload_frame_limit() { report(); }"),
    ])?;
    let other = repo(&[(
        "foreign.rs",
        "fn payload_limit() { payload_limit(48 * 1024); }",
    )])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    CodeIndex::new(&db, other.path().canonicalize()?.to_str().unwrap()).refresh()?;
    index().refresh()?;
    for limit in ["48KiB", "48 KiB", "48 * 1024", "49152", "48 << 10"] {
        let ctx = index().context(&format!("payload limit {limit}"))?;
        let first = &ctx.targets[0];
        assert_eq!(first.path, "wire.rs", "{limit}");
        assert!(first.snippet.contains(guard), "{limit}");
        assert_eq!(
            first.snippet,
            src.lines().collect::<Vec<_>>()[first.start - 1..first.end].join("\n")
        );
        assert!(!ctx.targets.iter().any(|e| e.path == "foreign.rs"));
    }
    let explicit = index().context("payload limit 48 KiB in cache.rs")?;
    assert_eq!(explicit.targets[0].path, "cache.rs");
    fs::write(path.join("wire.rs"), "fn receive_frame() { revised(); }\n")?;
    let stale = index().context("payload limit 48 KiB")?;
    assert!(!stale.targets.iter().any(|e| e.path == "wire.rs"));
    fs::write(path.join("wire.rs"), src)?;
    assert!(
        Command::new("git")
            .current_dir(&path)
            .args(["rm", "--cached", "-q", "wire.rs"])
            .status()?
            .success()
    );
    fs::write(path.join(".gitignore"), "wire.rs\n")?;
    let hidden = index().context("payload limit 48 KiB")?;
    assert!(!hidden.targets.iter().any(|e| e.path == "wire.rs"));
    Ok(())
}

#[test]
fn compact_quantity_disambiguates_equal_limits_with_a_joined_file_name() -> Result<()> {
    let tmp = repo(&[
        (
            "file.rs",
            "fn read_file() {\n    let chunk_size = 12 * 1024;\n}",
        ),
        (
            "packetqueue.rs",
            "fn start() {\n    let chunk_size = 12 * 1024;\n}",
        ),
        (
            "packetqueueold.rs",
            "fn read_file() {\n    let chunk_size = 12 * 1024;\n}",
        ),
    ])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = CodeIndex::new(&db, path.to_str().unwrap());
    index.refresh()?;
    let ctx = index.context("Where is the 12 KiB chunk size for a packet queue file?")?;
    assert_eq!(ctx.targets[0].path, "packetqueue.rs");
    assert!(ctx.targets[0].snippet.contains("12 * 1024"));
    Ok(())
}

#[test]
fn compact_forwarded_field_includes_only_the_resolved_change() -> Result<()> {
    let source = format!(
        "package spool\n\
         type Policy struct {{\n    QueueDepth int\n}}\n\
         func NewSpool() *Spool {{\n    return openSpool(Policy{{}})\n}}\n\
         func openSpool(p Policy) *Spool {{\n    if p.QueueDepth == 0 {{\n        p.QueueDepth = recommendedDepth\n    }}\n    return commit(p)\n}}\n\
         func unrelated(p Policy) {{\n    if p.QueueDepth == 0 {{\n        p.QueueDepth = otherDepth\n    }}\n}}\n{}",
        "// unrelated padding\n".repeat(183)
    );
    let tmp = repo(&[("spool.go", &source)])?;
    let db = Connection::open_in_memory()?;
    let path = tmp.path().canonicalize()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let bare = index().context("NewSpool")?;
    assert_eq!(bare.targets.len(), 1);
    assert!(bare.related_definitions.is_empty());
    let query = "NewSpool 参数中未设置 QueueDepth 时在哪里赋值？";
    let ctx = index().context(query)?;
    let branch = ctx
        .related_definitions
        .iter()
        .find(|e| e.name == "openSpool")
        .unwrap();
    assert_eq!((branch.start, branch.end), (9, 11));
    assert_eq!(branch.omitted_ranges, [[8, 8], [12, 13]]);
    assert_eq!(
        branch.snippet,
        source.lines().collect::<Vec<_>>()[8..11].join("\n")
    );
    let mut seen = std::collections::HashSet::new();
    for item in ctx.targets.iter().chain(&ctx.related_definitions) {
        assert!((item.start..=item.end).all(|line| seen.insert(line)));
    }
    // A long indentation and a dense expression exercise the byte and
    // token caps independently, with the same resolved call and field.
    for (rhs, over_bytes) in [
        (format!("{}1", " ".repeat(520)), true),
        (format!("{}1", "1+".repeat(100)), false),
    ] {
        let snippet = branch.snippet.replace("recommendedDepth", &rhs);
        assert_eq!(snippet.len() > 512, over_bytes);
        let mut item = serde_json::to_value(branch)?;
        item["snippet"] = snippet.into();
        assert_eq!(
            memora_code::token_count(&item.to_string()) > 128,
            !over_bytes
        );
        fs::write(
            path.join("spool.go"),
            source.replace("recommendedDepth", &rhs),
        )?;
        index().refresh()?;
        let capped = index().context(query)?;
        assert_eq!(capped.targets[0].name, ctx.targets[0].name);
        assert!(
            !capped
                .related_definitions
                .iter()
                .any(|e| e.name == "openSpool")
        );
    }
    // Keep the field declaration and the guard in the index, but remove
    // the call edge. A matching field alone cannot justify this delegation.
    fs::write(
        path.join("spool.go"),
        source.replace("return openSpool(Policy{})", "return nil"),
    )?;
    index().refresh()?;
    let unrelated = index().context(query)?;
    assert!(
        !unrelated
            .related_definitions
            .iter()
            .any(|e| e.name == "openSpool")
    );
    Ok(())
}

#[test]
fn compact_quantity_checks_shared_imports_when_a_macro_hides_the_declaration() -> Result<()> {
    let tmp = repo(&[("Cargo.toml", "[package]\nname = \"transport\"\n")])?;
    let path = tmp.path().canonicalize()?;
    fs::create_dir(path.join("src"))?;
    let declaration = "    const PACKET_LIMIT: usize = 6 * 1024;";
    let source = format!("feature_gate! {{\n{declaration}\n}}\n");
    fs::write(path.join("src/limits.rs"), &source)?;
    for op in ["receive", "send"] {
        fs::write(
            path.join(format!("src/{op}.rs")),
            format!(
                "use crate::limits::PACKET_LIMIT;\npub fn {op}_packet() {{ check(PACKET_LIMIT); }}\n"
            ),
        )?;
    }
    assert!(
        Command::new("git")
            .current_dir(&path)
            .args(["add", "src"])
            .status()?
            .success()
    );
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    index().refresh()?;
    let q = "Where is the 6KiB packet limit shared by send and receive?";
    let ctx = index().context(q)?;
    assert_eq!(ctx.targets[0].path, "src/limits.rs");
    assert!(ctx.targets[0].snippet.contains(declaration));
    let missing = || -> Result<bool> {
        Ok(!index()
            .context(q)?
            .targets
            .iter()
            .any(|e| e.path == "src/limits.rs"))
    };
    // A stale target and a current target with the wrong operator both fail.
    fs::write(path.join("src/limits.rs"), source.replace('*', "+"))?;
    assert!(missing()?);
    index().refresh()?;
    assert!(missing()?);
    for comment in [
        "/* Previous setting:\n    const PACKET_LIMIT: usize = 6 * 1024;\n    */",
        "const PACKET_LIMIT: usize = /* old /* units */ (6 * 1024) */ 8192;",
        "const TEXT: &str = r#\"\n    const PACKET_LIMIT: usize = 6 * 1024;\n    \"#;",
    ] {
        fs::write(
            path.join("src/limits.rs"),
            format!("feature_gate! {{\n    {comment}\n    const PACKET_LIMIT: usize = 8192;\n}}\n"),
        )?;
        index().refresh()?;
        assert!(missing()?, "{comment}");
    }
    fs::write(path.join("src/limits.rs"), source)?;
    fs::write(
        path.join("src/send.rs"),
        "pub fn send_packet() { send(); }\n",
    )?;
    index().refresh()?;
    assert!(missing()?);
    Ok(())
}

#[test]
fn compact_default_requires_an_unambiguous_write_before_a_real_call() -> Result<()> {
    let source = format!(
        "function computeUsage(settings) {{\n    return settings.capacity - used;\n}}\n\n{}\nfunction submit(settings) {{\n    settings.capacity ??= 42;\n{}    return computeUsage(settings);\n}}\n{}",
        "// filler\n".repeat(330),
        "    // work\n".repeat(370),
        "// footer\n".repeat(280)
    );
    let tmp = repo(&[("jobs.js", &source)])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = || CodeIndex::new(&db, path.to_str().unwrap());
    let q = "In computeUsage how does capacity determine usage when the default applies?";
    let call = |params: &str, args: &str| {
        source
            .replace(
                "function computeUsage(settings)",
                &format!("function computeUsage({params})"),
            )
            .replace(
                "return computeUsage(settings);",
                &format!("return computeUsage({args});"),
            )
    };
    for (code, expected) in [
        (source.clone(), true),
        (call("settings, other", "previous, settings"), false),
        (call("other, settings", "previous, settings"), true),
        (call("other, settings", "'a,b', /* slot */ settings"), true),
        (call("other, settings", "...previous, settings"), false),
        (
            call("settings", "{ignored: true, settings, extra: true}"),
            false,
        ),
        (call("...settings", "settings"), false),
        (
            source.replace(
                "settings.capacity ??= 42;",
                "function configure(settings) {\n        settings.capacity ??= 42;\n    }",
            ),
            false,
        ),
        (
            source.replace(
                "settings.capacity ??= 42;",
                "records.map(settings => {\n        settings.capacity ??= 42;\n    });",
            ),
            false,
        ),
        (
            source.replace(
                "return computeUsage(settings);",
                "log(settings); return computeUsage(previous);",
            ),
            false,
        ),
        (
            source.replace("return computeUsage(settings);", "return 0;"),
            false,
        ),
        (
            source.replace("settings.capacity ??= 42;", "other.capacity ??= 42;"),
            false,
        ),
        (
            source.replace(
                "settings.capacity ??= 42;",
                "settings.capacity ??= 42;\n    settings.capacity ||= 7;",
            ),
            false,
        ),
        (
            source.replace("settings.capacity ??= 42;", "// settings.capacity ??= 42;"),
            false,
        ),
    ] {
        fs::write(path.join("jobs.js"), &code)?;
        index().refresh()?;
        let page = index().context(q)?;
        assert_eq!(page.targets[0].name, "computeUsage");
        let default = page
            .related_definitions
            .iter()
            .find(|e| e.snippet.trim() == "settings.capacity ??= 42;");
        assert_eq!(
            default.map(|e| e.name.as_str()),
            expected.then_some("submit"),
            "{:?}",
            code.lines()
                .filter(|s| s.contains("computeUsage") || s.contains("??="))
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}

#[test]
fn compact_full_file_can_supply_a_call_to_an_uncovered_helper() -> Result<()> {
    let caller = "from helpers import allocate_slot\n\ndef submit(record):\n    return allocate_slot(record)\n";
    let helpers = format!(
        "def slot_count():\n    return len(records)\n\n{}def allocate_slot(record):\n    return record.index\n{}",
        "# filler\n".repeat(500),
        "# footer\n".repeat(400)
    );
    let tmp = repo(&[("jobs.py", caller), ("helpers.py", &helpers)])?;
    let path = tmp.path().canonicalize()?;
    let db = Connection::open_in_memory()?;
    let index = CodeIndex::new(&db, path.to_str().unwrap());
    index.refresh()?;
    let q = "How does submit use the slot count?";
    for linked in [true, false] {
        if !linked {
            db.execute("UPDATE code_call SET resolution='heuristic'", [])?;
        }
        let page = index.context(q)?;
        assert!(
            page.targets
                .iter()
                .any(|e| e.path == "jobs.py" && e.start == 1 && e.end == 4),
            "{page:?}"
        );
        assert!(
            page.targets.iter().any(|e| e.name == "slot_count"),
            "{page:?}"
        );
        assert_eq!(
            page.related_definitions
                .iter()
                .any(|e| e.name == "allocate_slot" && e.snippet.contains("return record.index")),
            linked,
            "{page:?}"
        );
    }
    Ok(())
}
