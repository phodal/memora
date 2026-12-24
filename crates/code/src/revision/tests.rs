use super::*;
use std::{fs, process::Command};

#[test]
fn link_results_keep_duplicate_sites_and_their_order() -> Result<()> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE code_file(id INTEGER PRIMARY KEY,project TEXT);
         INSERT INTO code_file VALUES (1,'project');
         CREATE TABLE code_symbol(id INTEGER PRIMARY KEY,file INTEGER);
         INSERT INTO code_symbol VALUES (1,1),(2,1),(3,1);
         CREATE TABLE code_call(caller,line,name,receiver,target,resolution,confidence,col);
         INSERT INTO code_call VALUES
            (1,7,'linked','',2,'import',0.9,1),
            (1,7,'linked','',3,'name',0.7,2),
            (1,7,'unresolved','',2,'import',0.9,1),
            (1,7,'unresolved','',NULL,NULL,NULL,2);",
    )?;
    let call = |name: &str| RevRelation {
        from_id: "caller".into(),
        to_id: format!("unresolved::{name}"),
        kind: "CALLS".into(),
        line: 7,
        resolution: "unresolved".into(),
        confidence: 0.0,
        provenance: Provenance::Ambiguous,
        call_name: name.into(),
        call_receiver: String::new(),
    };
    let mut edges = [call("linked"), call("unresolved"), call("linked")];
    let mut links = ResolvedLinks::default();
    let symbols = [(1, "caller"), (2, "first"), (3, "last")]
        .into_iter()
        .map(|(row, name)| {
            let id = links.strings.intern(name);
            (
                row,
                LinkSymbol {
                    id,
                    canonical: id,
                    name: id,
                },
            )
        })
        .collect();
    links.read_calls(&db, "project", &symbols, (1, 3))?;
    for edge in &mut edges {
        links.apply_relation(edge);
    }
    assert_eq!(
        edges.each_ref().map(|edge| edge.to_id.as_str()),
        ["last", "unresolved::unresolved", "last"]
    );
    assert_eq!(edges[0].resolution, "name");
    assert_eq!(edges[2].confidence, 0.7);
    assert_eq!(edges[1].provenance, Provenance::Ambiguous);
    Ok(())
}

#[test]
fn parse_cache_evicts_by_bytes_without_invalidating_active_units() {
    let mut cache = ParseCache::default();
    let first = Arc::new(ParsedUnit::default());
    let second = Arc::new(ParsedUnit::default());
    let key = |name: &str| ("rs".to_owned(), name.to_owned());
    cache.insert(key("first"), first.clone(), 40, 64);
    cache.insert(key("second"), second.clone(), 40, 64);
    assert!(!cache.entries.contains_key(&key("first")));
    assert_eq!(cache.bytes, 40);
    assert!(Arc::ptr_eq(&cache.entries[&key("second")].unit, &second));
    assert_eq!(Arc::strong_count(&first), 1);
    cache.insert(key("oversize"), first.clone(), 80, 64);
    assert!(!cache.entries.contains_key(&key("oversize")));
    assert_eq!(cache.bytes, 40);
}

#[test]
fn transient_schema_defaults_only_raw_relation_evidence() -> Result<()> {
    let db = Connection::open_in_memory()?;
    memora_storage::apply_sql(&db, &transient_schema())?;
    let default_value = |table: &str, column: &str| {
        db.query_row(
            "SELECT dflt_value FROM pragma_table_info(?1) WHERE name=?2",
            [table, column],
            |row| row.get::<_, Option<String>>(0),
        )
    };
    assert_eq!(
        default_value("code_rel", "resolution")?.as_deref(),
        Some("'unresolved'")
    );
    assert_eq!(
        default_value("code_rel", "confidence")?.as_deref(),
        Some("0.0")
    );
    assert_eq!(default_value("code_call", "resolution")?, None);
    assert_eq!(default_value("code_call", "confidence")?, None);
    Ok(())
}

#[test]
fn index_projection_preserves_graph_parse_facts() -> Result<()> {
    for (path, source) in [
        (
            "lib.rs",
            "struct Worker { value: i32 }\nimpl Worker { fn read(&self) -> i32 { self.value } }\n#[test]\nfn test_worker() { assert_eq!(Worker { value: 1 }.read(), 1); }\n",
        ),
        (
            "app.py",
            "from dataclasses import dataclass\n@dataclass\nclass Worker:\n    value: int\n    def read(self):\n        return self.value\ndef run(worker: Worker):\n    return worker.read()\n",
        ),
        (
            "app.tsx",
            "import { useState } from 'react';\nexport function App() { const [count] = useState(0); return <div>{count}</div>; }\n",
        ),
        (
            "app.ts",
            "export class Worker { value = 1; read(): number { return this.value; } }\nexport async function run(w: Worker) { return await w.read(); }\n",
        ),
        (
            "app.go",
            "package app\nimport \"fmt\"\ntype Worker struct { Value int }\nfunc (w *Worker) Read() int { fmt.Println(w.Value); return w.Value }\n",
        ),
        (
            "Worker.java",
            "package sample;\nclass Worker implements Runnable { public void run() { helper(); } void helper() {} }\n",
        ),
        (
            "worker.kt",
            "class Worker { fun work() = helper() }\nfun helper() = 1\n",
        ),
        (
            "ledger.c",
            "int helper(void) { return 1; }\nint run(void) { return helper(); }\n",
        ),
        (
            "worker.sql",
            "CREATE TABLE account (id int);\nCREATE VIEW current AS SELECT id FROM account;\n",
        ),
        (
            "ledger.cob",
            "       IDENTIFICATION DIVISION.\n       PROGRAM-ID. LEDGER.\n       PROCEDURE DIVISION.\n       MAIN.\n           PERFORM HELPER.\n       HELPER.\n           GOBACK.\n",
        ),
        ("dispatch.sh", "helper() { echo ok; }\nrun() { helper; }\n"),
        (
            "ledger.cue",
            include_str!("../../tests/fixtures/cue/ledger.cue"),
        ),
        (
            "ledger.pl",
            include_str!("../../tests/fixtures/perl/Ledger.pl"),
        ),
    ] {
        let index = parse_one(path, source, ExtractMode::Index)?;
        let projected = ParsedUnit::from(crate::tree::ParsedFile {
            digest: crate::digest(source),
            symbols: index.symbols,
            imports: index.imports,
            impls: index.impls,
            package: index.package,
        });
        let expected = parse_one(path, source, ExtractMode::Graph)?;
        assert!(!expected.symbols.is_empty(), "{path}");
        assert_eq!(projected.symbols, expected.symbols, "{path}");
        assert_eq!(projected.imports, expected.imports, "{path}");
        assert_eq!(projected.impls, expected.impls, "{path}");
        assert_eq!(projected.package, expected.package, "{path}");
    }
    Ok(())
}

#[test]
fn revision_reuses_exact_indexed_blobs_and_reparses_dirty_sources() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let nested = root.join("nested");
    fs::create_dir(&nested)?;
    let clean = "pub fn stable_revision_blob_cache_target_20261221() -> i32 { 1 }\n";
    let committed = "mod shared;\nfn stable_revision_blob_cache_caller_20261221() { shared::stable_revision_blob_cache_target_20261221(); }\n";
    let dirty = "fn dirty_revision_blob_cache_caller_20261221() {}\n";
    fs::write(nested.join("shared.rs"), clean)?;
    fs::write(nested.join("lib.rs"), committed)?;
    let git = |args: &[&str]| -> Result<()> {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()?
                .success(),
            "git {args:?}"
        );
        Ok(())
    };
    git(&["init", "-q"])?;
    git(&["config", "user.email", "test@example.invalid"])?;
    git(&["config", "user.name", "Test"])?;
    git(&["add", "."])?;
    git(&["-c", "commit.gpgsign=false", "commit", "-qm", "initial"])?;
    fs::write(nested.join("lib.rs"), dirty)?;

    let db = Connection::open_in_memory()?;
    crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    let repo = GitRepo::open(nested.to_str().unwrap())?;
    let repository = git::repository_key(repo.root())?;
    assert!(crate::blob::load_exact(&db, &repository, "shared.rs", clean)?.is_some());
    assert!(crate::blob::load_exact(&db, &repository, "lib.rs", committed)?.is_none());
    assert!(crate::blob::load_exact(&db, &repository, "lib.rs", dirty)?.is_some());

    let rev = repo.resolve("HEAD")?;
    let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
    let graph = RevisionGraph::load_selected(
        &repo,
        &rev,
        Some(&db),
        &selected,
        RevisionDepth::Resolved,
    )?;
    // The exact unchanged product was read from the working index, while
    // the dirty file needed a fresh revision parse. Neither global nor
    // committed cache contains these distinct fixture bytes beforehand.
    assert!(revcache::load(&db, "rs", &revcache::digest(clean))?.is_none());
    assert!(revcache::load(&db, "rs", &revcache::digest(committed))?.is_some());
    assert!(
        graph
            .symbols
            .iter()
            .all(|symbol| !symbol.name.starts_with("dirty_"))
    );
    assert_eq!(graph.files["shared.rs"], revcache::digest(clean));
    assert_eq!(graph.files["lib.rs"], revcache::digest(committed));
    assert!(graph.relations.iter().any(|edge| {
        edge.kind == "CALLS"
            && edge
                .from_id
                .contains("stable_revision_blob_cache_caller_20261221")
            && edge
                .to_id
                .contains("stable_revision_blob_cache_target_20261221")
    }));
    Ok(())
}

#[test]
fn indexed_payload_batch_reparses_corrupt_entries_and_reuses_duplicates() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let valid = "fn indexed_payload_batch_valid_20261221() -> i32 { 41 }\n";
    let invalid = "fn indexed_payload_batch_invalid_20261221() -> i32 { 42 }\n";
    let mismatch = "fn indexed_payload_batch_mismatch_20261221() -> i32 { 43 }\n";
    let blobs = BTreeMap::from([
        ("a.rs".to_owned(), valid.to_owned()),
        ("b.rs".to_owned(), invalid.to_owned()),
        ("c.rs".to_owned(), mismatch.to_owned()),
        ("d.rs".to_owned(), valid.to_owned()),
    ]);
    for (path, source) in &blobs {
        fs::write(root.join(path), source)?;
    }
    init_repo(&root)?;
    let db = Connection::open_in_memory()?;
    crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    db.execute(
        "UPDATE code_blob SET payload=? WHERE digest=?",
        params![b"invalid json".as_slice(), crate::digest(invalid)],
    )?;
    db.execute(
        "UPDATE code_blob SET payload=CAST(json_set(CAST(payload AS TEXT),'$.digest','wrong') AS BLOB) WHERE digest=?",
        [crate::digest(mismatch)],
    )?;
    let repository = git::repository_key(&root)?;
    let units = parse_many(&blobs, Some(&db), Some(&repository), ExtractMode::Graph)?;
    for (path, source) in &blobs {
        let expected = parse_one(path, source, ExtractMode::Graph)?;
        assert_eq!(units[path].symbols, expected.symbols, "{path}");
        assert_eq!(units[path].imports, expected.imports, "{path}");
    }
    assert!(Arc::ptr_eq(&units["a.rs"], &units["d.rs"]));
    assert!(revcache::load(&db, "rs", &revcache::digest(valid))?.is_none());
    assert!(revcache::load(&db, "rs", &revcache::digest(invalid))?.is_some());
    assert!(revcache::load(&db, "rs", &revcache::digest(mismatch))?.is_some());
    Ok(())
}

#[test]
fn batched_revision_matches_full_projection_across_file_boundaries() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(root.join("api.py"), "def target():\n    return 7\n")?;
    for i in 0..512 {
        fs::write(
            root.join(format!("m{i:03}.py")),
            format!(
                "from api import target\ndef call_{i}(x):\n    target(); target()\n    x.unknown()\n    return target()\n"
            ),
        )?;
    }
    init_repo(&root)?;
    let repo = GitRepo::open(root.to_str().unwrap())?;
    let rev = repo.resolve("HEAD")?;
    let paths = crate::RevisionPathRules::default().select(&repo, &rev)?;
    let expected =
        RevisionGraph::load_selected(&repo, &rev, None, &paths, RevisionDepth::Resolved)?;
    let partial = RevisionGraph::for_diff(&repo, &rev, None)?;
    assert!(
        partial.relations.iter().eq(expected
            .relations
            .iter()
            .filter(|edge| edge.kind == "CALLS"))
    );
    assert!(partial.unresolved_calls.is_empty());
    let db = Connection::open_in_memory()?;
    let check = |actual: RevisionGraph| -> Result<()> {
        assert_eq!(actual.files, expected.files);
        assert_eq!(actual.externals, expected.externals);
        assert_eq!(actual.relations, expected.relations);
        assert_eq!(
            serde_json::to_value(&actual.symbols)?,
            serde_json::to_value(&expected.symbols)?
        );
        assert!(!actual.unresolved_calls.is_empty());
        assert_eq!(
            serde_json::to_value(&actual.unresolved_calls)?,
            serde_json::to_value(&expected.unresolved_calls)?
        );
        Ok(())
    };
    for cache in [None, Some(&db), Some(&db)] {
        check(RevisionGraph::load_selected_for_cache(
            &repo,
            &rev,
            cache,
            &paths,
            RevisionDepth::Resolved,
        )?)?;
    }
    // After indexing the same large revision, the cache loader must
    // prefer trusted source projections to the cold batched linker.
    crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    check(RevisionGraph::load_selected_for_cache(
        &repo,
        &rev,
        Some(&db),
        &paths,
        RevisionDepth::Resolved,
    )?)?;
    let blobs = repo.tree_blobs(&rev, &paths.source)?;
    let projected = RevisionGraph::try_project(&db, &repo, &blobs, &[])?
        .expect("certified projection for the indexed revision");
    check(projected)?;
    Ok(())
}

fn init_repo(root: &Path) -> Result<()> {
    let git = |args: &[&str]| -> Result<()> {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(root)
                .args(args)
                .status()?
                .success(),
            "git {args:?}"
        );
        Ok(())
    };
    git(&["init", "-q"])?;
    git(&["config", "user.email", "test@example.invalid"])?;
    git(&["config", "user.name", "Test"])?;
    git(&["add", "."])?;
    git(&["-c", "commit.gpgsign=false", "commit", "-qm", "initial"])
}

#[test]
fn revision_reuses_resolved_index_rows_with_full_relation_parity() -> Result<()> {
    let other = tempfile::tempdir()?;
    let other_root = other.path().canonicalize()?;
    fs::write(other_root.join("lib.rs"), "fn unrelated() {}\n")?;
    init_repo(&other_root)?;
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("lib.rs"),
        "mod worker;\nuse worker::{helper, second};\nfn caller() -> i32 { helper(); helper() }\nfn probe() -> i32 { second() }\n",
    )?;
    fs::write(
        root.join("worker.rs"),
        "pub fn helper() -> i32 { 1 }\npub fn second() -> i32 { 1 }\ntrait Read { fn read(&self) -> i32; }\nstruct Worker { value: i32 }\nimpl Read for Worker { fn read(&self) -> i32 { self.value } }\n",
    )?;
    fs::write(root.join("README.md"), "# Worker\n")?;
    init_repo(&root)?;
    let db = Connection::open_in_memory()?;
    // The persistent symbol and file ids belong to a multi-project DB,
    // and hence differ from the transient revision database's ids.
    crate::CodeIndex::new(&db, other_root.to_str().unwrap()).refresh()?;
    crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    let repo = GitRepo::open(root.to_str().unwrap())?;
    let rev = repo.resolve("HEAD")?;
    let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
    let expected =
        RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
    let mut raw = RevisionGraph::default();
    raw.add_blobs(
        repo.tree_blobs(&rev, &selected.source)?,
        Some(&db),
        &repo,
        ExtractMode::Graph,
    )?;
    raw.manifests = repo
        .tree_blobs(&rev, &selected.manifests)?
        .into_iter()
        .map(|(path, text)| (PathBuf::from(path), text))
        .collect();
    let mut old_schema = raw.clone();
    let mut scratch = Connection::open_in_memory()?;
    memora_storage::apply_sql(&scratch, include_str!("../schema.sql"))?;
    let tx = scratch.transaction()?;
    let old_links = old_schema.resolve_links_in(&tx)?;
    tx.commit()?;
    old_schema.apply_links(old_links);
    let reused = raw
        .try_reuse_links(&db, &repo, &selected)
        .expect("certified links");
    raw.apply_links(reused);
    let compare = |actual: &RevisionGraph| -> Result<()> {
        assert_eq!(actual.files, expected.files);
        assert_eq!(actual.externals, expected.externals);
        assert_eq!(actual.manifests, expected.manifests);
        assert_eq!(
            serde_json::to_value(&actual.symbols)?,
            serde_json::to_value(&expected.symbols)?
        );
        assert_eq!(
            serde_json::to_value(&actual.relations)?,
            serde_json::to_value(&expected.relations)?
        );
        Ok(())
    };
    compare(&old_schema)?;
    compare(&raw)?;
    compare(&RevisionGraph::load_selected(
        &repo,
        &rev,
        Some(&db),
        &selected,
        RevisionDepth::Resolved,
    )?)?;
    assert!(
        expected
            .relations
            .iter()
            .any(|r| r.resolution == "return_flow")
    );
    assert!(expected.relations.iter().any(|r| r.kind == "CALLS"));
    assert!(expected.relations.iter().any(|r| r.kind == "IMPORTS"));

    // A numeric target from another project must never be accepted even
    // when it points to an existing symbol in the same database.
    let foreign: i64 = db.query_row(
        "SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=?",
        [other_root.to_str().unwrap()],
        |row| row.get(0),
    )?;
    let project = root.to_str().unwrap();
    for sql in [
        "UPDATE code_rel SET target=?1 WHERE rowid=(SELECT c.rowid FROM code_rel c
         JOIN code_symbol s ON s.id=c.src JOIN code_file f ON f.id=s.file
         WHERE f.project=?2 AND c.target IS NOT NULL LIMIT 1)",
        "UPDATE code_call SET target=?1 WHERE rowid=(SELECT c.rowid FROM code_call c
         JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file
         WHERE f.project=?2 AND c.target IS NOT NULL LIMIT 1)",
    ] {
        let tx = db.unchecked_transaction()?;
        assert_eq!(tx.execute(sql, params![foreign, project])?, 1);
        assert!(ResolvedLinks::read(&tx, project, &expected.symbols).is_err());
        tx.rollback()?;
    }

    fs::write(root.join("worker.rs"), "pub fn changed() {}\n")?;
    crate::CodeIndex::new(&db, root.to_str().unwrap()).refresh()?;
    let mut dirty = RevisionGraph::default();
    dirty.add_blobs(
        repo.tree_blobs(&rev, &selected.source)?,
        Some(&db),
        &repo,
        ExtractMode::Graph,
    )?;
    assert!(dirty.try_reuse_links(&db, &repo, &selected).is_none());
    compare(&RevisionGraph::load_selected(
        &repo,
        &rev,
        Some(&db),
        &selected,
        RevisionDepth::Resolved,
    )?)?;
    Ok(())
}

#[test]
fn resolved_chunks_reuse_unchanged_sources_and_group_exact_sites() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("main.py"),
        "import os\nfrom helper import work\ndef entry():\n    return work()\n",
    )?;
    fs::write(root.join("helper.py"), "def work():\n    return 1\n")?;
    fs::write(
        root.join("unrelated.py"),
        "def isolated(x):\n    return x\n",
    )?;
    init_repo(&root)?;
    let project = root.to_str().unwrap();
    let db = Connection::open_in_memory()?;
    let index = crate::CodeIndex::new(&db, project);
    let repo = GitRepo::open(project)?;
    index.refresh()?;

    let check = |graph: &RevisionGraph, studio: bool| -> Result<()> {
        let paths = crate::RevisionPathRules::default().select(&repo, &graph.rev)?;
        let mut expected = RevisionGraph::load_selected(
            &repo,
            &graph.rev,
            None,
            &paths,
            RevisionDepth::Resolved,
        )?;
        if studio {
            expected
                .relations
                .retain(crate::revision_cache::studio_edge);
            expected.unresolved_calls.clear();
            expected.externals.clear();
        }
        assert_eq!(graph.files, expected.files);
        assert_eq!(graph.symbols, expected.symbols);
        assert_eq!(graph.relations, expected.relations);
        assert_eq!(graph.externals, expected.externals);
        assert_eq!(
            serde_json::to_vec(&graph.unresolved_calls)?,
            serde_json::to_vec(&expected.unresolved_calls)?
        );
        let full = index
            .architecture_graph(graph, crate::architecture::ArchitectureOptions::default())?;
        let grouped = index.architecture_graph_for_studio(
            graph,
            crate::architecture::ArchitectureOptions::default(),
        )?;
        assert_eq!(full.topology_hash, grouped.topology_hash);
        assert_eq!(full.dependencies, grouped.dependencies);
        let mut sites = BTreeMap::<(usize, usize), (usize, Vec<usize>)>::new();
        for group in graph.relation_groups().expect("resolved chunks") {
            for pair in &group.symbols {
                let entry = sites.entry((pair.from, pair.to)).or_default();
                entry.0 += pair.calls;
                entry
                    .1
                    .extend(pair.sites.iter().map(|site| group.offset + site));
            }
        }
        let ids = graph
            .symbols
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i))
            .collect::<HashMap<_, _>>();
        let mut expected_sites = BTreeMap::<(usize, usize), (usize, Vec<usize>)>::new();
        for (i, r) in expected.relations.iter().enumerate() {
            if !matches!(r.kind.as_str(), "DEFINES" | "CONTAINS")
                && let (Some(&a), Some(&b)) =
                    (ids.get(r.from_id.as_str()), ids.get(r.to_id.as_str()))
            {
                let entry = expected_sites.entry((a, b)).or_default();
                entry.0 += usize::from(r.kind == "CALLS");
                entry.1.push(i);
            }
        }
        assert_eq!(sites, expected_sites);
        Ok(())
    };
    let checksums = || -> Result<BTreeMap<String, Vec<u8>>> {
        Ok(db.prepare("SELECT f.path,r.checksum FROM code_graph_resolved r JOIN code_file f ON f.id=r.file WHERE f.project=?")?.query_map([project],|r| Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    };
    let original = index.load_revision("HEAD")?;
    check(&original, false)?;
    assert!(
        original
            .relations
            .iter()
            .any(|r| !crate::revision_cache::studio_edge(r))
    );
    check(&index.load_studio_revision("HEAD")?, true)?;
    let cached: (i64, Vec<u8>) =
        db.query_row("SELECT rowid,payload FROM code_revision_graph", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    assert!(cached.1.starts_with(b"MCGSEG02"));
    check(&index.load_revision("HEAD")?, false)?;
    assert_eq!(
        db.query_row("SELECT rowid FROM code_revision_graph", [], |r| r
            .get::<_, i64>(0))?,
        cached.0
    );
    let before = checksums()?;
    assert_eq!(before.len(), 3);
    // Invalidation is part of the index transaction, including rollback.
    let tx = db.unchecked_transaction()?;
    tx.execute("UPDATE code_call SET target=NULL WHERE caller IN (SELECT s.id FROM code_symbol s JOIN code_file f ON f.id=s.file WHERE f.project=? AND f.path='main.py')",[project])?;
    assert!(!checksums()?.contains_key("main.py"));
    tx.rollback()?;
    assert_eq!(checksums()?, before);

    fs::write(
        root.join("main.py"),
        "import os\nfrom helper import work\ndef entry():\n    return work() + work()\n",
    )?;
    let git = |args: &[&str]| -> Result<()> {
        anyhow::ensure!(
            Command::new("git")
                .current_dir(&root)
                .args(args)
                .status()?
                .success(),
            "git failed"
        );
        Ok(())
    };
    git(&["add", "main.py"])?;
    git(&["-c", "commit.gpgsign=false", "commit", "-qm", "edit"])?;
    assert_eq!(index.refresh()?.parsed, 1);
    let dirty = checksums()?;
    assert!(!dirty.contains_key("main.py"));
    assert_eq!(dirty.get("unrelated.py"), before.get("unrelated.py"));
    check(&index.load_studio_revision("HEAD")?, true)?;
    let after = checksums()?;
    assert_eq!(after.len(), 3);
    assert_eq!(after.get("unrelated.py"), before.get("unrelated.py"));
    check(&index.load_studio_revision("HEAD")?, true)?;
    check(&index.load_revision("HEAD")?, false)?;
    // The optional cache is recoverable and never supplies missing sites.
    db.execute_batch("DELETE FROM code_revision_graph; DROP TABLE code_graph_resolved;")?;
    check(&index.load_revision("HEAD")?, false)?;
    assert_eq!(checksums()?.len(), 3);
    Ok(())
}

#[test]
fn derived_test_target_ignores_legacy_call_rowid_order() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("lib.rs"),
        "mod left; mod right;\n#[test] fn test_both() { left::run(); right::run(); }\n",
    )?;
    fs::write(root.join("left.rs"), "pub fn run() {}\n")?;
    fs::write(root.join("right.rs"), "pub fn run() {}\n")?;
    init_repo(&root)?;
    let project = root.to_str().unwrap();
    let db = Connection::open_in_memory()?;
    crate::CodeIndex::new(&db, project).refresh()?;
    let target = || -> Result<String> {
        Ok(db.query_row("SELECT f.path FROM code_rel r JOIN code_symbol t ON t.id=r.target JOIN code_file f ON f.id=t.file WHERE r.kind='TESTS' AND r.receiver='call' AND r.name='run'", [], |row|row.get(0))?)
    };
    let canonical = target()?;
    assert_eq!(canonical, "left.rs");
    // A legacy migration may preserve all parser-owned call fields while
    // changing their SQLite rowids. Same-line competing derived keys must
    // still use the same winner as a clean transient link.
    assert_eq!(db.execute("UPDATE code_call SET rowid=1000000-rowid WHERE caller IN (SELECT id FROM code_symbol WHERE name='test_both') AND name='run'", [])?, 2);
    graph::link(&db, project, &PathDeps::default())?;
    assert_eq!(target()?, canonical);
    let repo = GitRepo::open(project)?;
    let rev = repo.resolve("HEAD")?;
    let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
    let expected =
        RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
    assert!(
        expected
            .try_certify_existing(&db, &repo, &selected)
            .is_some()
    );
    // Updating just the losing callee must still stage every competing
    // call of the unchanged test, not replace its edge with the loser.
    fs::write(root.join("right.rs"), "pub fn run() { let _ = 1; }\n")?;
    anyhow::ensure!(
        Command::new("git")
            .current_dir(&root)
            .args(["-c", "commit.gpgsign=false", "commit", "-qam", "body edit"])
            .status()?
            .success(),
        "commit body edit"
    );
    let report = crate::CodeIndex::new(&db, project).refresh()?;
    assert_eq!(report.parsed, 1);
    assert_eq!(target()?, canonical);
    let rev = repo.resolve("HEAD")?;
    let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
    let expected =
        RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
    assert!(crate::revision_reuse::can_reuse(
        &db, &repo, &expected, &selected
    )?);
    let actual = RevisionGraph::load_selected(
        &repo,
        &rev,
        Some(&db),
        &selected,
        RevisionDepth::Resolved,
    )?;
    assert_eq!(actual.relations, expected.relations);
    Ok(())
}

#[test]
fn legacy_index_certificate_requires_exact_projection_and_raw_evidence() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::write(
        root.join("lib.rs"),
        "pub fn helper() -> i32 { 1 }\npub fn caller() -> i32 { helper(); helper() }\n",
    )?;
    fs::write(root.join("README.md"), "# Legacy\n")?;
    init_repo(&root)?;
    let db = Connection::open_in_memory()?;
    let project = root.to_str().unwrap();
    crate::CodeIndex::new(&db, project).refresh()?;
    let repo = GitRepo::open(project)?;
    let rev = repo.resolve("HEAD")?;
    let selected = crate::RevisionPathRules::default().select(&repo, &rev)?;
    let expected =
        RevisionGraph::load_selected(&repo, &rev, None, &selected, RevisionDepth::Resolved)?;
    let certificate = || -> Result<Option<i64>> {
        use rusqlite::OptionalExtension;
        Ok(db
            .query_row(
                "SELECT trusted FROM code_relation_certificate WHERE project=?",
                [project],
                |r| r.get(0),
            )
            .optional()?)
    };
    let load = || -> Result<()> {
        let actual = RevisionGraph::load_selected(
            &repo,
            &rev,
            Some(&db),
            &selected,
            RevisionDepth::Resolved,
        )?;
        assert_eq!(actual.files, expected.files);
        assert_eq!(actual.externals, expected.externals);
        assert_eq!(actual.relations, expected.relations);
        Ok(())
    };

    // A legacy database lacks certificate evidence despite having exactly
    // the same edge and resolver rows as the immutable reference graph.
    crate::revision_reuse::revoke(&db, project)?;
    assert_eq!(certificate()?, None);
    assert!(
        expected
            .try_certify_existing(&db, &repo, &selected)
            .is_some(),
        "auditable legacy index should bypass transient construction"
    );
    assert_eq!(certificate()?, Some(1));
    crate::revision_reuse::revoke(&db, project)?;
    load()?;
    assert_eq!(certificate()?, Some(1));
    load()?;

    // An unobserved receiver inference difference leaves the visible export
    // unchanged but cannot certify a future semantic incremental link.
    crate::revision_reuse::revoke(&db, project)?;
    db.execute("UPDATE code_call SET inference='latent-mismatch'", [])?;
    load()?;
    assert_eq!(certificate()?, Some(0));
    load()?;

    // A stale relation target must not receive even an output-only
    // certificate. The independently linked revision is still returned.
    crate::revision_reuse::revoke(&db, project)?;
    assert!(
        db.execute(
            "UPDATE code_call SET target=NULL WHERE target IS NOT NULL",
            [],
        )? > 0
    );
    load()?;
    assert_eq!(certificate()?, None);
    Ok(())
}
