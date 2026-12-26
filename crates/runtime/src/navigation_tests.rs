use crate::library::Filter;
use crate::workbench::{Command, Workbench};
use anyhow::{Result, ensure};
use memora_memory::Review;
use serde_json::json;
use std::fs;
#[test]
fn empty_first_import_finishes_without_calling_a_model() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    fs::create_dir(home.join("empty"))?;
    let mut app = Workbench::open(home.join("db"), home, None)?;
    let scope = Some(app.library.open("~/empty")?);
    app.dispatch(Command::ScanAndOrganize, scope, 1)?;
    let start = std::time::Instant::now();
    loop {
        let job = app.dispatch(Command::Progress, scope, 1)?;
        if job["running"] == false {
            assert_eq!(job["scanned"], 0);
            assert!(job["error"].is_null());
            break;
        }
        ensure!(start.elapsed().as_secs() < 5, "scan timed out");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(app.dispatch(Command::Brief, scope, 2)?["run"].is_null());
    Ok(())
}

#[test]
fn global_browse_keeps_same_named_projects_distinct_and_writes_scoped() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let home = tmp.path().canonicalize()?;
    let db = home.join("library.sqlite3");
    let mut ids = vec![];
    for name in ["east", "west"] {
        let dir = home.join(name).join("demo");
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("AGENTS.md"),
            format!("Use the {name} engine for builds"),
        )?;
        let mut c = memora_memory::MemoryStore::open(&db, &dir)?;
        c.scan(&home, false, 1)?;
        assert!(c.inbox(1, 1)?.is_empty());
        ids.push(c.search(None, Some(memora_memory::State::Source), 1, 1)?[0].id);
    }
    let mut app = Workbench::open(db.clone(), home.clone(), None)?;
    let list = app.dispatch(Command::Projects, None, 2)?;
    assert!(list["initial"].is_null());
    let projects = list["projects"].as_array().unwrap();
    assert_eq!(projects.len(), 2);
    let east = projects[0]["id"].as_i64();
    let west = projects[1]["id"].as_i64();
    assert_ne!(east, west);
    assert_eq!(app.library.open("~/east/demo/.")?, east.unwrap());
    let query = |filter| Command::Browse {
        filter,
        search: "engine".into(),
        offset: 0,
    };
    let all = app.dispatch(query(Filter::Records), None, 3)?;
    assert_eq!(all["items"].as_array().unwrap().len(), 2);
    assert_ne!(all["items"][0]["project"], all["items"][1]["project"]);
    assert!(
        app.dispatch(
            Command::Detail {
                id: ids[0],
                occurrence: None
            },
            west,
            3
        )
        .is_err()
    );
    let adopt = || Command::Review {
        id: ids[0],
        action: Review::Approve,
    };
    assert!(app.dispatch(adopt(), None, 4).is_err());
    assert!(app.dispatch(adopt(), west, 4).is_err());
    app.dispatch(adopt(), east, 4)?;
    let active = app.dispatch(query(Filter::Active), None, 5)?;
    assert_eq!(active["items"][0]["project"].as_i64(), east);
    let lab = || Command::Lab {
        task: "engine".into(),
        trial: vec![],
        budget: 1024,
    };
    assert_eq!(
        app.dispatch(lab(), west, 5)?["actual"]["selected"],
        json!([])
    );
    assert_eq!(
        app.dispatch(lab(), east, 5)?["actual"]["selected"],
        json!([ids[0]])
    );
    assert!(app.dispatch(lab(), None, 5).is_err());
    fs::create_dir(home.join("empty"))?;
    let empty = app.library.open("~/empty")?;
    assert!(app.library.open("~/missing").is_err());
    drop(app);
    let mut reopened = Workbench::open(db, home.clone(), None)?;
    let list = reopened.dispatch(Command::Projects, None, 6)?;
    assert_eq!(list["projects"][0]["id"], empty);
    assert_eq!(list["projects"][0]["records"], 0);
    assert_eq!(list["projects"].as_array().unwrap().len(), 3);
    Ok(())
}
