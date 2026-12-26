use anyhow::Result;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
pub fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_memora"))
        .current_dir(root)
        .args(["--project", ".", "--db", "../db.sqlite", "--home", "."])
        .args(args)
        .output()
        .unwrap()
}
pub fn read(root: &Path, args: &[&str]) -> Value {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?} {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}
pub fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Tester",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}
pub fn repo(dir: &Path) -> Result<std::path::PathBuf> {
    let root = dir.join("project");
    fs::create_dir(&root)?;
    git(&root, &["init", "-q"]);
    fs::write(
        root.join("pay.rs"),
        "pub fn retry() {\n    if cancelled {\n        state.key = fresh();\n    }\n    send(state.receipt);\n}\n",
    )?;
    fs::write(
        root.join("refs.go"),
        "package refs\nfunc compare() string {\n return \"master..HEAD\"\n}\n",
    )?;
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "current behavior"]);
    Ok(root)
}
