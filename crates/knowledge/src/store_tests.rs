use super::*;

fn decision(id: &str) -> Node {
    Node {
        id: id.into(),
        kind: NodeKind::Decision,
        name: "Store raw metrics".into(),
        summary: "Keep a local aggregate".into(),
        aliases: vec![],
        provenance: Provenance {
            source: "design:metrics".into(),
            evidence: "Persist the result locally.".into(),
            scope: "project".into(),
            modality: Modality::Declared,
            confidence: 1.0,
            review_state: ReviewState::Approved,
            origin: Origin::ExplicitDeclaration,
        },
        digest: "unchanged".into(),
        source_digest: "source".into(),
        memory_id: None,
        symbol_id: None,
        path: None,
        updated_at: 0,
    }
}

fn write_build(
    store: &KnowledgeStore<'_>,
    nodes: &BTreeMap<String, Node>,
    context: &BTreeMap<String, String>,
    now: i64,
) -> Result<()> {
    let tx = store.db.unchecked_transaction()?;
    store.upsert_build_nodes(nodes, context, now)?;
    store.reconcile(nodes, &BTreeMap::new())?;
    tx.commit()?;
    Ok(())
}

#[test]
fn build_fts_replaces_old_terms_and_preserves_scope_and_review() -> Result<()> {
    let db = Connection::open_in_memory()?;
    let store = KnowledgeStore::new(&db, "main-project")?;
    let other = KnowledgeStore::new(&db, "other-project")?;
    let main = decision("main");
    other.upsert_node(&decision("other"), 1)?;
    let nodes = BTreeMap::from([(main.id.clone(), main)]);
    let old = BTreeMap::from([("main".to_owned(), "daybreak".to_owned())]);
    write_build(&store, &nodes, &old, 1)?;
    assert_eq!(store.search("daybreak", false, 5, 1)?.len(), 1);
    assert!(other.search("daybreak", true, 5, 1)?.is_empty());
    store.review("main", ReviewAction::Revoke, "reviewer", 2)?;
    write_build(&store, &BTreeMap::new(), &BTreeMap::new(), 3)?;
    assert!(store.search("daybreak", true, 5, 3)?.is_empty());

    // Older stores may already have more than one FTS row for an ID.
    db.execute("INSERT INTO knowledge_terms VALUES('main', 'daybreak')", [])?;
    let new = BTreeMap::from([("main".to_owned(), "sunset".to_owned())]);
    write_build(&store, &nodes, &new, 4)?;
    assert!(store.search("daybreak", true, 5, 4)?.is_empty());
    assert!(store.search("sunset", false, 5, 4)?.is_empty());
    let found = store.search("sunset", true, 5, 4)?;
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].provenance.review_state, ReviewState::Revoked);
    let found_other = other.search("metrics", false, 5, 4)?;
    assert_eq!(found_other.len(), 1);
    assert_eq!(found_other[0].id, "other");
    Ok(())
}
