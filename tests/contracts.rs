#![cfg(feature = "cli")]
mod continuous;
use continuous::*;
use std::{fs, path::Path};
fn commit(p: &Path) {
    git(p, &["add", "."]);
    git(p, &["commit", "-qm", "contract"]);
}
#[test]
fn explicit_peers_match_only_current_contracts() -> anyhow::Result<()> {
    let d = tempfile::tempdir()?;
    let p = repo(d.path())?;
    let c = d.path().join("client");
    fs::create_dir(&c)?;
    git(&c, &["init", "-q"]);
    fs::write(
        p.join("api.ts"),
        r#"
        function pay() { return 1; }
        router.post("/payment",pay);
        app.get("/gone",show);
        bus.emit("checkout.complete", data);
        app.get("/method",get);
        // router.post("/hidden",hidden);
    "#,
    )?;
    fs::write(
        p.join("schema.graphql"),
        "type Query { invoice: String nested: String }",
    )?;
    commit(&p);
    fs::write(
        c.join("client.test.ts"),
        r#"
        function pay(){return fetch("/payment",{method:"POST"});}
        function test_payment(){ pay(); }
        axios.get("/gone");
        bus.on("checkout.complete",onCheckout);
        axios.post("/method");
        axios.post("/hidden");
    "#,
    )?;
    fs::write(
        c.join("query.graphql"),
        "query Report { total: invoice { nested } }",
    )?;
    commit(&c);
    let args = ["graph", "contracts", "--peer", "../client"];
    let all = read(&p, &args);
    assert_eq!(all["links"].as_array().unwrap().len(), 4, "{all}");
    assert_eq!(all["links"][0]["contract"], "graphql query invoice");
    assert_eq!(
        all["links"][2]["consumers"][0]["tests"][0]["path"],
        "client.test.ts"
    );
    assert_eq!(all["links"][3]["contract"], "message checkout.complete");
    fs::write(
        p.join("api.ts"),
        r#"
        function pay() { return 2; }
        router.post("/payment",pay);
        bus.emit("checkout.complete", data);
    "#,
    )?;
    commit(&p);
    let delta = read(
        &p,
        &[
            "graph",
            "contracts",
            "--peer",
            "../client",
            "--base",
            "HEAD~1",
        ],
    );
    assert_eq!(delta["links"].as_array().unwrap().len(), 2, "{delta}");
    assert_eq!(delta["links"][0]["change"], "removed");
    assert_eq!(delta["links"][0]["provider"], serde_json::json!([]));
    assert_eq!(delta["links"][1]["change"], "changed");
    fs::remove_file(c.join("client.test.ts"))?;
    commit(&c);
    let after = read(&p, &args);
    assert_ne!(after["peers"][0]["commit"], all["peers"][0]["commit"]);
    assert_eq!(after["links"].as_array().unwrap().len(), 1);
    fs::remove_dir_all(c)?;
    assert!(!run(&p, &args).status.success());
    Ok(())
}
