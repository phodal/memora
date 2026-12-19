use memora_session::{
    ConvertOptions, ExportTarget, Provider, convert_path, detect_provider, export_session,
    parse_session,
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
