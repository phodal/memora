use memora_session::{
    ConvertOptions, ExportTarget, Provider, convert_path, convert_text, detect_provider,
    export_session, parse_session,
};
use std::path::PathBuf;

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("testdata")
        .join(name)
}

fn convert(name: &str) -> memora_session::ConvertReport {
    convert_path(&fixture(name), &ConvertOptions::default()).unwrap()
}

#[test]
fn detects_and_converts_each_product() {
    let expected = [
        ("claude.jsonl", Provider::Claude, 4),
        ("codex.jsonl", Provider::Codex, 4),
        ("cursor.jsonl", Provider::Cursor, 2),
        ("pi.jsonl", Provider::Pi, 2),
        ("omnigent.jsonl", Provider::Omnigent, 2),
        ("orca.jsonl", Provider::Orca, 2),
    ];
    for (name, provider, items) in expected {
        let text = std::fs::read_to_string(fixture(name)).unwrap();
        assert_eq!(detect_provider(&text).unwrap(), provider, "{name}");
        let report = convert(name);
        assert_eq!(report.provider, provider);
        assert_eq!(report.session.items.len(), items, "{name}");
        let encoded = export_session(&report.session, ExportTarget::Universal).unwrap();
        let parsed = parse_session(encoded.as_bytes()).unwrap();
        assert_eq!(parsed.items.len(), items);
        assert_eq!(parsed.header.schema, "memora.session/v1");
        let again = memora_session::convert_text(
            &encoded,
            &ConvertOptions {
                provider: Some(Provider::Universal),
                portable: true,
                ..ConvertOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            again.session.items.len(),
            items,
            "{name} universal round trip"
        );
        assert!(again.session.header.workspace.cwd.is_none());
    }
}

#[test]
fn claude_round_trip_keeps_tool_pairing() {
    let report = convert("claude.jsonl");
    assert_eq!(
        report.session.header.native_session_id.as_deref(),
        Some("a1b2c3d4-1234-5678-9abc-def012345678")
    );
    assert_eq!(report.session.items[1].name.as_deref(), Some("Read"));
    assert_eq!(
        report.session.items[1].call_id.as_deref(),
        Some("toolu_read_1")
    );
    let exported = export_session(&report.session, ExportTarget::Claude).unwrap();
    let again = memora_session::convert_text(
        &exported,
        &ConvertOptions {
            provider: Some(Provider::Claude),
            portable: true,
            ..ConvertOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        again.session.items[1].call_id.as_deref(),
        Some("toolu_read_1")
    );
    assert!(again.session.header.workspace.cwd.is_none());
}

#[test]
fn omnigent_export_keeps_roles() {
    let report = convert("omnigent.jsonl");
    let exported = export_session(&report.session, ExportTarget::Omnigent).unwrap();
    assert!(exported.contains("\"record_type\":\"session_meta\""));
    let again = memora_session::convert_text(
        &exported,
        &ConvertOptions {
            provider: Some(Provider::Omnigent),
            ..ConvertOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        again.session.items[0].text.as_deref(),
        Some("What command runs one Python test?")
    );
}

#[test]
fn representative_orca_and_omnigent_fixtures_keep_tools() {
    let orca = convert("orca-adapter.jsonl");
    assert_eq!(orca.provider, Provider::Orca);
    assert_eq!(
        orca.session.header.native_session_id.as_deref(),
        Some("00000000-0000-4000-8000-00000000c1a0")
    );
    let user_turns = orca
        .session
        .items
        .iter()
        .filter(|item| item.role == memora_session::SessionRole::User)
        .count();
    assert_eq!(user_turns, 2);
    assert!(
        orca.session
            .items
            .iter()
            .any(|item| item.call_id.as_deref() == Some("toolu_016sNyp5R1LwYkaBUj9UKWYs"))
    );
    assert!(
        orca.session
            .items
            .iter()
            .any(|item| item.text.as_deref() == Some("FIRST DONE banana"))
    );

    let omnigent = convert("omnigent-debug.jsonl");
    assert_eq!(omnigent.provider, Provider::Omnigent);
    assert!(
        omnigent
            .session
            .items
            .iter()
            .any(|item| item.kind == memora_session::SessionItemKind::Reasoning)
    );
    assert_eq!(
        omnigent
            .session
            .items
            .iter()
            .find(|item| item.kind == memora_session::SessionItemKind::ToolCall)
            .and_then(|item| item.call_id.as_deref()),
        Some("call_debug_test")
    );
    let codex = export_session(&omnigent.session, ExportTarget::Codex).unwrap();
    let again = memora_session::convert_text(
        &codex,
        &ConvertOptions {
            provider: Some(Provider::Codex),
            portable: true,
            ..ConvertOptions::default()
        },
    )
    .unwrap();
    assert!(
        again
            .session
            .items
            .iter()
            .any(|item| item.call_id.as_deref() == Some("call_debug_test"))
    );
    let cursor_tools = convert("cursor-tools.jsonl");
    assert_eq!(cursor_tools.provider, Provider::Cursor);
    assert_eq!(
        cursor_tools
            .session
            .items
            .iter()
            .find(|item| item.kind == memora_session::SessionItemKind::ToolCall)
            .and_then(|item| item.call_id.as_deref()),
        Some("call_cursor_1")
    );
    let cursor_exported = export_session(&cursor_tools.session, ExportTarget::Cursor).unwrap();
    let cursor_round_trip = memora_session::convert_text(
        &cursor_exported,
        &ConvertOptions {
            provider: Some(Provider::Cursor),
            portable: true,
            ..ConvertOptions::default()
        },
    )
    .unwrap();
    assert!(
        cursor_round_trip
            .session
            .items
            .iter()
            .any(|item| item.call_id.as_deref() == Some("call_cursor_1"))
    );

    let cursor = export_session(&omnigent.session, ExportTarget::Cursor).unwrap();
    let cursor_again = memora_session::convert_text(
        &cursor,
        &ConvertOptions {
            provider: Some(Provider::Cursor),
            ..ConvertOptions::default()
        },
    )
    .unwrap();
    assert!(
        cursor_again.session.items.iter().any(|item| item
            .text
            .as_deref()
            .is_some_and(|text| text.contains("1 passed")))
            || cursor_again
                .session
                .items
                .iter()
                .any(|item| item.kind == memora_session::SessionItemKind::ToolResult)
    );
}

#[test]
fn secrets_are_redacted_not_copied() {
    let report = convert("secret.jsonl");
    let text = report.session.items[0].text.as_deref().unwrap();
    assert!(text.contains("[redacted]"));
    assert!(!text.to_ascii_lowercase().contains("authorization: bearer"));
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning == "redacted_secret")
    );
}

#[test]
fn parse_session_rejects_unsafe_ids() {
    for id in [
        "../../../../pr69-victim",
        "..",
        ".hidden",
        "ses/escape",
        "ses\\escape",
        "",
    ] {
        let text = format!(
            "{{\"schema\":\"memora.session/v1\",\"record\":\"session\",\"id\":{},\"provider\":\"universal\"}}\n{{\"schema\":\"memora.session/v1\",\"record\":\"item\",\"id\":\"itm_1\",\"seq\":1,\"kind\":\"message\",\"role\":\"user\",\"text\":\"hi\"}}\n",
            serde_json::to_string(id).unwrap()
        );
        let error = parse_session(text.as_bytes()).unwrap_err();
        assert!(error.to_string().contains("session id"), "{id:?}: {error}");
    }
    parse_session(
        b"{\"schema\":\"memora.session/v1\",\"record\":\"session\",\"id\":\"ses_safe-id_1\",\"provider\":\"universal\"}\n{\"schema\":\"memora.session/v1\",\"record\":\"item\",\"id\":\"itm_1\",\"seq\":1,\"kind\":\"message\",\"role\":\"user\",\"text\":\"hi\"}\n",
    )
    .unwrap();
}

#[test]
fn universal_jsonl_is_redacted() {
    let text = concat!(
        "{\"schema\":\"memora.session/v1\",\"record\":\"session\",\"id\":\"ses_universal1\",\"provider\":\"universal\",\"title\":\"deploy with ghp_ABCDEFGHIJKLMNOPQRSTUV\"}\n",
        "{\"schema\":\"memora.session/v1\",\"record\":\"item\",\"id\":\"itm_1\",\"seq\":1,\"kind\":\"message\",\"role\":\"user\",\"text\":\"Authorization: Bearer abcdefghijklmnop\\nAuthorization: Basic abcdefghijklmnop\\nAKIAIOSFODNN7EXAMPLE\\ngho_ABCDEFGHIJKLMNOPQRSTUV\\nAWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY\\n\\\"password\\\":\\\"hunter2\\\"\"}\n",
        "{\"schema\":\"memora.session/v1\",\"record\":\"item\",\"id\":\"itm_2\",\"seq\":2,\"kind\":\"tool_call\",\"role\":\"assistant\",\"call_id\":\"c1\",\"name\":\"Bash\",\"input\":{\"password\":\"hunter2\",\"command\":\"echo ok\"}}\n",
    );
    let report = convert_text(
        text,
        &ConvertOptions {
            provider: Some(Provider::Universal),
            portable: true,
            ..ConvertOptions::default()
        },
    )
    .unwrap();
    let encoded = export_session(&report.session, ExportTarget::Universal).unwrap();
    let brief = export_session(&report.session, ExportTarget::Brief).unwrap();
    for secret in [
        "ghp_ABCDEFGHIJKLMNOPQRSTUV",
        "gho_ABCDEFGHIJKLMNOPQRSTUV",
        "abcdefghijklmnop",
        "AKIAIOSFODNN7EXAMPLE",
        "hunter2",
        "wJalrXUtnFEMI",
    ] {
        assert!(
            !encoded.contains(secret),
            "{secret} leaked into universal export"
        );
        assert!(!brief.contains(secret), "{secret} leaked into brief");
    }
    assert!(encoded.contains("[redacted]"));
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning == "redacted_secret")
    );
}

#[test]
fn native_header_titles_are_redacted() {
    let text = concat!(
        "{\"type\":\"user\",\"uuid\":\"user-1\",\"sessionId\":\"a1b2c3d4-1234-5678-9abc-def012345678\",\"customTitle\":\"deploy with ghp_ABCDEFGHIJKLMNOPQRSTUV\",\"cwd\":\"/repo\",\"message\":{\"role\":\"user\",\"content\":\"inspect TODO.md\"}}\n",
        "{\"type\":\"assistant\",\"uuid\":\"assistant-1\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Done.\"}]}}\n",
    );
    let report = convert_text(
        text,
        &ConvertOptions {
            provider: Some(Provider::Claude),
            portable: true,
            ..ConvertOptions::default()
        },
    )
    .unwrap();
    let title = report.session.header.title.as_deref().unwrap();
    assert!(title.contains("[redacted]"));
    assert!(!title.contains("ghp_ABCDEFGHIJKLMNOPQRSTUV"));
    let brief = export_session(&report.session, ExportTarget::Brief).unwrap();
    assert!(!brief.contains("ghp_ABCDEFGHIJKLMNOPQRSTUV"));
}

#[test]
fn malformed_native_jsonl_lines_are_warned() {
    let text = concat!(
        "{\"type\":\"user\",\"uuid\":\"user-1\",\"sessionId\":\"a1b2c3d4-1234-5678-9abc-def012345678\",\"cwd\":\"/repo\",\"message\":{\"role\":\"user\",\"content\":\"inspect TODO.md\"}}\n",
        "{\"type\":\"assistant\",\"uuid\":\"assistant-1\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Done.\"}]}\n",
        "{\"type\":\"assistant\",\"uuid\":\"assistant-2\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Still here.\"}]}}\n",
    );
    let report = convert_text(
        text,
        &ConvertOptions {
            provider: Some(Provider::Claude),
            portable: true,
            ..ConvertOptions::default()
        },
    )
    .unwrap();
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("malformed JSONL line 2")),
        "{:?}",
        report.warnings
    );
    assert!(
        report
            .session
            .items
            .iter()
            .any(|item| item.text.as_deref() == Some("Still here."))
    );
    assert!(
        !report
            .session
            .items
            .iter()
            .any(|item| item.text.as_deref() == Some("Done."))
    );
}
