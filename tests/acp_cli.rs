//! `memora acp` over real stdio, driven by the harness ACP client.
use memora::runtime::StdioClient;
use std::{path::PathBuf, process::Command};

#[test]
fn memora_acp_initialize_prompt_cancel_and_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("demo");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(
        project.join("AGENTS.md"),
        "Keep ACP sessions bound to one project.\n",
    )
    .unwrap();
    let db = dir.path().join("test.db");
    let bin = env!("CARGO_BIN_EXE_memora");
    let status = Command::new(bin)
        .args([
            "--db",
            db.to_str().unwrap(),
            "--home",
            dir.path().to_str().unwrap(),
            "--project",
            project.to_str().unwrap(),
            "scan",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let inbox = Command::new(bin)
        .args([
            "--db",
            db.to_str().unwrap(),
            "--home",
            dir.path().to_str().unwrap(),
            "--project",
            project.to_str().unwrap(),
            "search",
            "ACP",
        ])
        .output()
        .unwrap();
    assert!(inbox.status.success());
    let items: serde_json::Value = serde_json::from_slice(&inbox.stdout).unwrap();
    let id = items
        .get(0)
        .and_then(|item| item.get("id"))
        .and_then(|id| id.as_i64())
        .expect("scan should import the project policy");
    let review = Command::new(bin)
        .args([
            "--db",
            db.to_str().unwrap(),
            "--home",
            dir.path().to_str().unwrap(),
            "--project",
            project.to_str().unwrap(),
            "review",
            &id.to_string(),
            "approve",
        ])
        .status()
        .unwrap();
    assert!(review.success());

    let client = StdioClient::spawn_program(
        PathBuf::from(bin),
        &[
            "--db",
            db.to_str().unwrap(),
            "--home",
            dir.path().to_str().unwrap(),
            "--project",
            project.to_str().unwrap(),
            "acp",
        ],
        &[("MEMORA_ACP_HOLD_MS", "400")],
    )
    .expect("spawn memora acp");
    assert!(
        client
            .agent_name()
            .is_some_and(|name| name.starts_with("memora ")),
        "{:?}",
        client.agent_name()
    );
    let session = client.new_session(&project).expect("session/new");
    let reply = client
        .prompt(&session, "ACP sessions")
        .expect("session/prompt");
    assert_eq!(reply.stop_reason.as_deref(), Some("end_turn"));
    assert!(
        !reply.updates.is_empty(),
        "expected streamed session/update chunks, got {:?}",
        reply
    );
    assert!(
        reply
            .answer
            .contains("Keep ACP sessions bound to one project"),
        "{}",
        reply.answer
    );

    let cancelled = client
        .prompt_and_cancel(&session, "ACP sessions")
        .expect("session/cancel");
    assert_eq!(cancelled.stop_reason.as_deref(), Some("cancelled"));
    client.shutdown().expect("clean EOF shutdown");
}
