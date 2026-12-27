//! CLI and stdio MCP coverage for WorkItem session binding and Context Pack paging.
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

fn memora_bin() -> Option<PathBuf> {
    option_env!("CARGO_BIN_EXE_memora").map(PathBuf::from)
}

fn git_ok(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

fn init_repo(dir: &Path) {
    git_ok(dir, &["init", "-q", "-b", "main"]);
    git_ok(dir, &["config", "user.email", "memora@example.com"]);
    git_ok(dir, &["config", "user.name", "Memora"]);
    fs::write(dir.join("work.rs"), "fn work() {}\n").unwrap();
    git_ok(dir, &["add", "work.rs"]);
    git_ok(dir, &["commit", "-q", "-m", "seed"]);
}

fn cli(bin: &Path, project: &Path, db: &Path, args: &[&str]) -> std::process::Output {
    Command::new(bin)
        .arg("--db")
        .arg(db)
        .arg("--project")
        .arg(project)
        .args(args)
        .current_dir(project)
        .output()
        .unwrap()
}

fn cli_json(bin: &Path, project: &Path, db: &Path, args: &[&str]) -> Value {
    let output = cli(bin, project, db, args);
    assert!(
        output.status.success(),
        "memora {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

struct McpClient {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    seq: u64,
}

impl McpClient {
    fn start(
        bin: &Path,
        project: &Path,
        db: &Path,
        agent: Option<&str>,
        session: Option<&str>,
    ) -> Self {
        let mut command = Command::new(bin);
        command
            .arg("--db")
            .arg(db)
            .arg("--project")
            .arg(project)
            .arg("mcp");
        if let Some(agent) = agent {
            command.args(["--agent", agent]);
        }
        if let Some(session) = session {
            command.args(["--session", session]);
        }
        let mut child = command
            .current_dir(project)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self {
            child,
            stdin,
            stdout,
            seq: 0,
        };
        client.rpc(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "session-bind", "version": "1"}
            }),
        );
        client.notify("notifications/initialized", json!({}));
        client
    }

    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.seq += 1;
        let msg = json!({"jsonrpc": "2.0", "id": self.seq, "method": method, "params": params});
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
        loop {
            let mut line = String::new();
            self.stdout.read_line(&mut line).unwrap();
            let reply: Value = serde_json::from_str(&line).unwrap();
            if reply.get("method").and_then(Value::as_str)
                == Some("notifications/tools/list_changed")
            {
                continue;
            }
            assert_eq!(reply["id"], self.seq, "{reply}");
            assert!(reply.get("result").is_some(), "{reply}");
            return reply["result"].clone();
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        let msg = json!({"jsonrpc": "2.0", "method": method, "params": params});
        writeln!(self.stdin, "{msg}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.rpc("tools/call", json!({"name": name, "arguments": arguments}));
        assert!(
            result.get("isError").and_then(Value::as_bool) != Some(true),
            "{result}"
        );
        serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn close(mut self) {
        drop(self.stdin);
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn cli_handoff_context_pages_with_cursor_and_max_bytes() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    init_repo(&project);
    let db = root.path().join("memora.db");
    let prepared = cli_json(
        &bin,
        &project,
        &db,
        &[
            "handoff",
            "prepare",
            "--title",
            "Page the frozen pack",
            "--goal",
            "Read the immutable Context Pack through CLI cursor paging",
            "--query",
            "cursor paging",
        ],
    );
    let handoff_id = prepared["handoff_id"].as_str().unwrap();
    let first = cli_json(
        &bin,
        &project,
        &db,
        &[
            "handoff",
            "context",
            handoff_id,
            "--section",
            "all",
            "--max-bytes",
            "64",
        ],
    );
    assert_eq!(first["truncated"], true, "{first}");
    assert_eq!(first["content"]["encoding"], "utf-8-slice");
    let cursor = first["next_cursor"].as_str().expect("next cursor");
    let first_text = first["content"]["text"].as_str().unwrap();
    assert!(!first_text.is_empty());
    assert!(first_text.len() <= 64);

    let second = cli_json(
        &bin,
        &project,
        &db,
        &[
            "handoff",
            "context",
            handoff_id,
            "--section",
            "all",
            "--max-bytes",
            "64",
            "--cursor",
            cursor,
        ],
    );
    assert_eq!(second["content"]["encoding"], "utf-8-slice");
    assert_eq!(second["content"]["offset"], first_text.len() as u64);
    let second_text = second["content"]["text"].as_str().unwrap();
    assert!(!second_text.is_empty());
    assert_ne!(first_text, second_text);
}

#[test]
fn work_handoff_preserves_abandoned_approaches_across_sessions_and_refresh() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    init_repo(&project);
    let db = root.path().join("memora.db");
    let attempts = json!([
        {"approach": "Rerun import with the existing manifest", "reason": "The file list was stale"},
        {"approach": "Rebuild the cache entry in place"},
    ]);
    let mut request = json!({
        "work_item": {"title": "Resume an import", "goal": "Recover the remaining work"},
        "reason": "agent_switch",
        "progress": {"completed": ["Reproduced the error"]},
        "context_request": {"include_memory": false},
        "idempotency_key": "resume-import"
    });
    let mut writer = McpClient::start(&bin, &project, &db, Some("codex"), Some("writer-1"));
    let legacy = writer.call("handoff.prepare", request.clone());
    request["progress"]["failed_approaches"] = json!([]);
    let repeated = writer.call("handoff.prepare", request.clone());
    assert_eq!(legacy["handoff_id"], repeated["handoff_id"]);

    request["idempotency_key"] = json!("resume-import-with-attempts");
    request["progress"]["failed_approaches"] = attempts.clone();
    let prepared = writer.call("handoff.prepare", request.clone());
    request["progress"]["failed_approaches"][0]["reason"] = json!("Different reason");
    let conflict = writer.rpc(
        "tools/call",
        json!({
            "name": "handoff.prepare", "arguments": request
        }),
    );
    assert_eq!(conflict["isError"], true);
    writer.close();

    let mut reader = McpClient::start(&bin, &project, &db, Some("codex"), Some("reader-2"));
    let prior = reader.call(
        "handoff.context",
        json!({
            "handoff_id": legacy["handoff_id"], "section": "progress"
        }),
    );
    assert!(prior["content"].get("failed_approaches").is_none());
    let arguments = json!({"handoff_id": prepared["handoff_id"], "section": "progress"});
    let before = reader.call("handoff.context", arguments.clone());
    assert_eq!(before["content"]["failed_approaches"], attempts);
    assert_eq!(before["content"]["provenance"], "declared");
    reader.call(
        "handoff.refresh",
        json!({
            "handoff_id": prepared["handoff_id"], "expected_version": prepared["version"]
        }),
    );
    let after = reader.call("handoff.context", arguments);
    assert_eq!(after["content"], before["content"]);
    reader.close();
}

#[test]
fn mcp_session_flag_rejects_invalid_ids_and_treats_blank_as_unset() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    init_repo(&project);
    let db = root.path().join("memora.db");

    for invalid in ["../escape", "sess/../x", "file:transcript"] {
        let output = cli(&bin, &project, &db, &["mcp", "--session", invalid]);
        assert!(
            !output.status.success(),
            "invalid --session {invalid} unexpectedly started"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("native session id") || stderr.contains("opaque identifier"),
            "{stderr}"
        );
    }
    let too_long = "a".repeat(257);
    let output = cli(&bin, &project, &db, &["mcp", "--session", &too_long]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("native session id"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let mut blank = McpClient::start(&bin, &project, &db, Some("claude"), Some("   "));
    let prepared = blank.call(
        "handoff.prepare",
        json!({
            "work_item": {
                "title": "Blank session stays unbound",
                "goal": "Whitespace --session must not inject an empty SessionRef"
            },
            "reason": "agent_switch"
        }),
    );
    let view = blank.call("handoff.get", json!({"handoff_id": prepared["handoff_id"]}));
    assert!(
        view["handoff"]["from_session"]["native_session_id"].is_null(),
        "{view}"
    );
    blank.close();
}

#[test]
fn mcp_session_flag_binds_prepare_and_accept_unless_overridden() {
    let Some(bin) = memora_bin() else {
        return;
    };
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    fs::create_dir(&project).unwrap();
    init_repo(&project);
    let db = root.path().join("memora.db");

    let mut default_agent = McpClient::start(&bin, &project, &db, None, Some("default-sess"));
    let prepared = default_agent.call(
        "handoff.prepare",
        json!({
            "work_item": {
                "title": "Bind default MCP agent",
                "goal": "Default --agent mcp stores provider other"
            },
            "reason": "agent_switch",
            "target": {"agent": "codex", "role": "implementer"}
        }),
    );
    let view = default_agent.call("handoff.get", json!({"handoff_id": prepared["handoff_id"]}));
    assert_eq!(
        view["handoff"]["from_session"]["native_session_id"],
        "default-sess"
    );
    assert_eq!(view["handoff"]["from_session"]["provider"], "other");
    default_agent.close();

    let mut writer = McpClient::start(
        &bin,
        &project,
        &db,
        Some("claude"),
        Some("  claude-native-1  "),
    );
    let prepared = writer.call(
        "handoff.prepare",
        json!({
            "work_item": {
                "title": "Bind Claude session",
                "goal": "Implicit source_session comes from --session"
            },
            "reason": "agent_switch",
            "target": {"agent": "codex", "role": "implementer"}
        }),
    );
    let view = writer.call("handoff.get", json!({"handoff_id": prepared["handoff_id"]}));
    assert_eq!(
        view["handoff"]["from_session"]["native_session_id"],
        "claude-native-1"
    );
    assert_eq!(view["handoff"]["from_session"]["provider"], "claude_code");

    let overridden = writer.call(
        "handoff.prepare",
        json!({
            "work_item": {
                "title": "Explicit source session wins",
                "goal": "Explicit source_session overrides --session"
            },
            "reason": "agent_switch",
            "target": {"agent": "codex", "role": "implementer"},
            "source_session": {
                "provider": "claude_code",
                "native_session_id": "explicit-writer"
            },
            "idempotency_key": "explicit-source"
        }),
    );
    let view = writer.call(
        "handoff.get",
        json!({"handoff_id": overridden["handoff_id"]}),
    );
    assert_eq!(
        view["handoff"]["from_session"]["native_session_id"],
        "explicit-writer"
    );
    writer.close();

    let mut reader = McpClient::start(&bin, &project, &db, Some("codex"), Some("codex-native-1"));
    let accepted = reader.call(
        "handoff.accept",
        json!({
            "handoff_id": prepared["handoff_id"],
            "expected_version": prepared["version"]
        }),
    );
    assert_eq!(accepted["status"], "accepted");
    let view = reader.call("handoff.get", json!({"handoff_id": prepared["handoff_id"]}));
    assert_eq!(
        view["handoff"]["target_session"]["native_session_id"],
        "codex-native-1"
    );
    assert_eq!(view["handoff"]["target_session"]["provider"], "codex");
    reader.close();

    let mut writer = McpClient::start(&bin, &project, &db, Some("claude"), Some("claude-native-2"));
    let prepared = writer.call(
        "handoff.prepare",
        json!({
            "work_item": {
                "title": "Override target session",
                "goal": "Explicit target_session overrides --session"
            },
            "reason": "agent_switch",
            "target": {"agent": "codex", "role": "implementer"},
            "idempotency_key": "override-target"
        }),
    );
    writer.close();

    let mut reader = McpClient::start(&bin, &project, &db, Some("codex"), Some("codex-native-2"));
    let accepted = reader.call(
        "handoff.accept",
        json!({
            "handoff_id": prepared["handoff_id"],
            "expected_version": prepared["version"],
            "target_session": {
                "provider": "codex",
                "native_session_id": "explicit-reader"
            }
        }),
    );
    assert_eq!(accepted["status"], "accepted");
    let view = reader.call("handoff.get", json!({"handoff_id": prepared["handoff_id"]}));
    assert_eq!(
        view["handoff"]["target_session"]["native_session_id"],
        "explicit-reader"
    );
    reader.close();
}
