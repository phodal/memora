use crate::adr::{Status, is_adr, is_decision};
use crate::domain::*;
use crate::store::KnowledgeStore;
use anyhow::{Result, ensure};
use rusqlite::OptionalExtension;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

const MAX_FILE_BYTES: u64 = 1_048_576;
const MAX_SYMBOLS: usize = 400;
const MAX_DOC_NODES: usize = 200;
// Keep the existing section allowance. A separate, smaller allowance
// prevents long manuals from consuming the budget for decision records.
const MAX_ADR_RECORDS: usize = MAX_DOC_NODES / 2;

pub fn build(store: &KnowledgeStore<'_>, now: i64) -> Result<BuildReport> {
    let root = Path::new(store.project());
    ensure!(root.is_dir(), "project directory is unavailable");
    let tx = store.connection().unchecked_transaction()?;
    let mut extracted = Extracted::default();
    let markdown = read_docs(root, store.project(), &mut extracted)?;
    read_other_docs(root, store.project(), &mut extracted)?;
    read_adr_records(root, store.project(), markdown, &mut extracted)?;
    read_crates(root, store.project(), &mut extracted)?;
    read_memories(store, now, &mut extracted)?;
    let operations = crate::discovery::operations(store, "")?;
    read_symbols(store, &mut extracted, &operations)?;
    link_relations(store.project(), &mut extracted);
    for claim in crate::discovery::discover(store, &extracted.nodes, &operations)? {
        extracted.add_relation(claim.implementation);
        for test in claim.tests {
            extracted.add_relation(test);
        }
        extracted.add_node(claim.rule);
    }

    for (boundary, relations) in
        crate::boundaries::proof::claims(store, &extracted.nodes, &operations)?
    {
        for rel in relations {
            extracted.add_relation(rel);
        }
        extracted.add_node(boundary);
    }
    store.upsert_build_nodes(&extracted.nodes, &extracted.search_context, now)?;
    for relation in extracted.relations.values() {
        store.upsert_relation(relation, now)?;
    }
    store.reconcile(&extracted.nodes, &extracted.relations)?;
    let revision = store.publish_revision(now, &extracted.source_digest())?;
    let pending = store
        .nodes(true, now)?
        .iter()
        .filter(|n| n.provenance.review_state == ReviewState::Pending)
        .count()
        + store
            .relations(true, now)?
            .iter()
            .filter(|r| r.provenance.review_state == ReviewState::Pending)
            .count();
    tx.commit()?;
    Ok(BuildReport {
        nodes: extracted.nodes.len(),
        relations: extracted.relations.len(),
        pending,
        sources: extracted.sources,
        skipped_sensitive: extracted.skipped_sensitive,
        skipped_unreadable: extracted.skipped_unreadable,
        revision,
    })
}

#[derive(Default)]
struct Extracted {
    nodes: BTreeMap<String, Node>,
    search_context: BTreeMap<String, String>,
    relations: BTreeMap<String, Relation>,
    sources: usize,
    skipped_sensitive: usize,
    skipped_unreadable: usize,
    hasher: blake3::Hasher,
}

impl Extracted {
    fn source_digest(&self) -> String {
        self.hasher.clone().finalize().to_hex().to_string()
    }

    fn add_node(&mut self, node: Node) {
        self.hasher.update(node.digest.as_bytes());
        self.nodes.entry(node.id.clone()).or_insert(node);
    }

    fn add_relation(&mut self, relation: Relation) {
        self.hasher.update(relation.digest.as_bytes());
        self.relations
            .entry(relation.id.clone())
            .or_insert(relation);
    }
}

fn read_docs(root: &Path, project: &str, extracted: &mut Extracted) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for name in ["README.md", "README.zh-CN.md", "AGENTS.md", "CLAUDE.md"] {
        let path = root.join(name);
        if path.is_file() {
            files.push(path);
        }
    }
    collect_markdown(&root.join("docs"), &mut files)?;
    collect_adrs(root, &mut files)?;
    files.sort();
    files.dedup();
    for path in &files {
        if extracted.nodes.len() >= MAX_DOC_NODES {
            break;
        }
        ingest_markdown(root, project, path, extracted)?;
    }
    Ok(files)
}

fn read_adr_records(
    root: &Path,
    project: &str,
    paths: Vec<PathBuf>,
    extracted: &mut Extracted,
) -> Result<()> {
    let mut added = 0;
    let indexed: HashSet<_> = extracted
        .nodes
        .values()
        .filter_map(|node| node.path.clone())
        .collect();
    for path in paths {
        if added == MAX_ADR_RECORDS {
            break;
        }
        let rel = relative(root, &path)?;
        // Keep one representative per otherwise unindexed document.
        if indexed.contains(&rel) {
            continue;
        }
        let Some(text) = read_project_file(root, &path)? else {
            continue;
        };
        if memora_storage::sensitive(&text) {
            continue;
        }
        let status = crate::adr::status(&text);
        if !status.allows_delivery() {
            continue;
        }
        let Some(record) = crate::adr::decision_record(&text) else {
            continue;
        };
        if !is_adr(&rel)
            && (!matches!(status, Status::Accepted | Status::Implemented) || !record.has_decision)
            || status == Status::Unspecified && !record.has_decision
        {
            continue;
        }
        let digest = blake3::hash(text.as_bytes()).to_hex().to_string();
        let node = doc_node(
            project,
            NodeKind::Decision,
            record.title,
            &record.evidence,
            &rel,
            &digest,
            record.line,
            Modality::Declared,
            ReviewState::Approved,
        );
        // The problem statement helps retrieve the decision. Keep the delivered
        // statement and evidence limited to the original decision record.
        if !record.search_context.is_empty() {
            extracted
                .search_context
                .insert(node.id.clone(), clip(&record.search_context, 400));
        }
        extracted.add_node(node);
        extracted.sources += 1;
        added += 1;
    }
    Ok(())
}

fn read_other_docs(root: &Path, project: &str, extracted: &mut Extracted) -> Result<()> {
    for path in crate::docs::collect_project_docs(root)? {
        if extracted.nodes.len() >= MAX_DOC_NODES {
            break;
        }
        match crate::docs::extract_document(root, &path) {
            crate::docs::ExtractOutcome::Skip(reason) => {
                let _ = reason;
                extracted.skipped_unreadable += 1;
            }
            crate::docs::ExtractOutcome::Text(doc) => {
                ingest_extracted(root, project, &path, &doc, extracted)?;
            }
        }
    }
    Ok(())
}

fn ingest_extracted(
    root: &Path,
    project: &str,
    path: &Path,
    doc: &crate::docs::ExtractedDoc,
    extracted: &mut Extracted,
) -> Result<()> {
    let rel = relative(root, path)?;
    let joined = doc
        .blocks
        .iter()
        .map(|block| format!("{}\n{}", block.heading, block.body))
        .collect::<Vec<_>>()
        .join("\n");
    if memora_storage::sensitive(&joined) {
        extracted.skipped_sensitive += 1;
        return Ok(());
    }
    extracted.sources += 1;
    let digest = blake3::hash(joined.as_bytes()).to_hex().to_string();
    let adr = is_adr(&rel);
    for block in &doc.blocks {
        if extracted.nodes.len() >= MAX_DOC_NODES {
            break;
        }
        let source = crate::docs::document_source(&rel, doc.format, &block.anchor);
        // A cell or slide is context for review. A tab called "Rules" or
        // an isolated "must" is insufficient to declare project policy.
        if matches!(doc.format, "xlsx" | "pptx") {
            extracted.add_node(doc_node_from(
                project,
                NodeKind::Concept,
                &block.heading,
                &block.body,
                &rel,
                &digest,
                &source,
                Modality::Intended,
                ReviewState::Pending,
            ));
            continue;
        }
        if block.heading.len() >= 3 {
            let (kind, modality, review_state) = classify_heading(&block.heading, adr);
            let evidence = if block.body.trim().is_empty() {
                format!("{rel} {} {}", doc.format, block.anchor)
            } else {
                clip(&block.body, 400)
            };
            extracted.add_node(doc_node_from(
                project,
                kind,
                &block.heading,
                &evidence,
                &rel,
                &digest,
                &source,
                modality,
                review_state,
            ));
        }
        for line in block.body.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if is_rule_line(trimmed) {
                extracted.add_node(doc_node_from(
                    project,
                    NodeKind::Rule,
                    &clip(strip_bullet(trimmed), 120),
                    trimmed,
                    &rel,
                    &digest,
                    &source,
                    Modality::Declared,
                    ReviewState::Approved,
                ));
            }
        }
        if adr && promotes_decision_section(&block.heading) && !block.body.trim().is_empty() {
            extracted.add_node(doc_node_from(
                project,
                NodeKind::Decision,
                &block.heading,
                &clip(&block.body, 400),
                &rel,
                &digest,
                &source,
                Modality::Declared,
                ReviewState::Approved,
            ));
        }
    }
    Ok(())
}

fn collect_markdown(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_markdown(&path, files)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("md") {
            files.push(path);
        }
    }
    Ok(())
}

fn collect_adrs(root: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for dir in [
        root.join("adr"),
        root.join("docs/adr"),
        root.join("docs/adrs"),
    ] {
        collect_markdown(&dir, files)?;
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if path.is_file()
                && name.ends_with(".md")
                && (name.contains("adr") || name.starts_with("adr"))
            {
                files.push(path);
            }
        }
    }
    Ok(())
}

fn ingest_markdown(
    root: &Path,
    project: &str,
    path: &Path,
    extracted: &mut Extracted,
) -> Result<()> {
    let Some(text) = read_project_file(root, path)? else {
        return Ok(());
    };
    if memora_storage::sensitive(&text) {
        extracted.skipped_sensitive += 1;
        return Ok(());
    }
    extracted.sources += 1;
    let rel = relative(root, path)?;
    let digest = blake3::hash(text.as_bytes()).to_hex().to_string();
    let adr = is_decision(&rel, &text);
    let mut heading = String::new();
    let mut heading_id = None;
    let mut section = String::new();
    let mut steps = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if let Some(title) = markdown_heading(trimmed) {
            flush_section(extracted, heading_id.as_deref(), &section);
            flush_workflow(project, &rel, &digest, &heading, &steps, extracted);
            heading = title;
            heading_id = None;
            section.clear();
            steps.clear();
            if heading.len() >= 3 {
                let (kind, modality, review_state) = classify_heading(&heading, adr);
                let node = doc_node(
                    project,
                    kind,
                    &heading,
                    &format!("{rel} heading"),
                    &rel,
                    &digest,
                    index + 1,
                    modality,
                    review_state,
                );
                heading_id = Some(node.id.clone());
                extracted.add_node(node);
            }
            continue;
        }
        if trimmed.is_empty() {
            continue;
        }
        section.push_str(trimmed);
        section.push('\n');
        if let Some(step) = numbered_step(trimmed) {
            steps.push((index + 1, step));
        }
        if is_rule_line(trimmed) {
            extracted.add_node(doc_node(
                project,
                NodeKind::Rule,
                &clip(strip_bullet(trimmed), 120),
                trimmed,
                &rel,
                &digest,
                index + 1,
                Modality::Declared,
                ReviewState::Approved,
            ));
        }
        if is_concept_line(trimmed)
            && let Some(name) = concept_name(trimmed)
        {
            extracted.add_node(doc_node(
                project,
                NodeKind::Concept,
                &name,
                trimmed,
                &rel,
                &digest,
                index + 1,
                Modality::Declared,
                ReviewState::Approved,
            ));
        }
        if let Some(capability) =
            capability_from_binding(project, trimmed, &rel, &digest, index + 1)
        {
            extracted.add_node(capability);
        }
    }
    flush_section(extracted, heading_id.as_deref(), &section);
    flush_workflow(project, &rel, &digest, &heading, &steps, extracted);
    if adr && promotes_decision_section(&heading) && !section.trim().is_empty() {
        extracted.add_node(doc_node(
            project,
            NodeKind::Decision,
            &heading,
            &clip(&section, 400),
            &rel,
            &digest,
            1,
            Modality::Declared,
            ReviewState::Approved,
        ));
    }
    if adr {
        let status = crate::adr::status(&text);
        let review = match status {
            Status::Pending | Status::Amended => Some(ReviewState::Pending),
            Status::Inactive => Some(ReviewState::Revoked),
            _ => None,
        };
        if let Some(review) = review {
            for node in extracted
                .nodes
                .values_mut()
                .filter(|n| n.path.as_deref() == Some(&rel))
            {
                node.provenance.review_state = review;
                node.digest = content_digest(&[&node.digest, "adr", review.as_str()]);
                extracted.hasher.update(node.digest.as_bytes());
            }
        }
    }
    Ok(())
}

fn flush_section(extracted: &mut Extracted, heading_id: Option<&str>, section: &str) {
    let Some(id) = heading_id else {
        return;
    };
    if section.trim().is_empty() {
        return;
    }
    if let Some(node) = extracted.nodes.get_mut(id) {
        let text = clip(section, 400);
        node.summary = text.clone();
        node.provenance.evidence = clip(&text, 240);
        node.digest = content_digest(&[
            node.kind.as_str(),
            &node.name,
            &node.summary,
            &node.source_digest,
        ]);
    }
}

fn flush_workflow(
    project: &str,
    rel: &str,
    digest: &str,
    heading: &str,
    steps: &[(usize, String)],
    extracted: &mut Extracted,
) {
    if heading.is_empty() || steps.len() < 2 {
        return;
    }
    let workflow = doc_node(
        project,
        NodeKind::Workflow,
        heading,
        &format!("{} steps in {rel}", steps.len()),
        rel,
        digest,
        steps[0].0,
        Modality::Declared,
        ReviewState::Approved,
    );
    let workflow_id = workflow.id.clone();
    extracted.add_node(workflow);
    for (line, step) in steps {
        let node = doc_node(
            project,
            NodeKind::Step,
            &format!("{heading} / {step}"),
            step,
            rel,
            digest,
            *line,
            Modality::Declared,
            ReviewState::Approved,
        );
        let step_id = node.id.clone();
        extracted.add_node(node);
        extracted.add_relation(make_relation(
            project,
            RelationKind::HasStep,
            &workflow_id,
            &step_id,
            format!("doc:{rel}"),
            format!("{rel}:{line} {step}"),
            digest,
            Modality::Declared,
            0.86,
            ReviewState::Approved,
            Origin::ExplicitDeclaration,
        ));
    }
}

fn read_crates(root: &Path, project: &str, extracted: &mut Extracted) -> Result<()> {
    let manifest = root.join("Cargo.toml");
    if manifest.is_file()
        && let Some(text) = read_project_file(root, &manifest)?
    {
        extracted.sources += 1;
        let digest = blake3::hash(text.as_bytes()).to_hex().to_string();
        if let Ok(value) = toml::from_str::<toml::Value>(&text) {
            if let Some(name) = value
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str())
            {
                extracted.add_node(component_node(
                    project,
                    name,
                    "Cargo.toml",
                    &digest,
                    "workspace package",
                ));
            }
            if let Some(members) = value
                .get("workspace")
                .and_then(|w| w.get("members"))
                .and_then(|m| m.as_array())
            {
                for member in members {
                    if let Some(path) = member.as_str() {
                        let crate_manifest = root.join(path).join("Cargo.toml");
                        if let Some(crate_text) = read_project_file(root, &crate_manifest)? {
                            extracted.sources += 1;
                            let crate_digest =
                                blake3::hash(crate_text.as_bytes()).to_hex().to_string();
                            if let Ok(crate_value) = toml::from_str::<toml::Value>(&crate_text)
                                && let Some(name) = crate_value
                                    .get("package")
                                    .and_then(|p| p.get("name"))
                                    .and_then(|n| n.as_str())
                            {
                                extracted.add_node(component_node(
                                    project,
                                    name,
                                    &format!("{path}/Cargo.toml"),
                                    &crate_digest,
                                    path,
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    if root.join("src").is_dir() {
        extracted.add_node(component_node(
            project,
            "src",
            "src",
            "directory",
            "host adapters",
        ));
    }
    Ok(())
}

fn read_memories(store: &KnowledgeStore<'_>, now: i64, extracted: &mut Extracted) -> Result<()> {
    let memories =
        memora_memory::knowledge_read::list_extractable(store.connection(), store.project())?;
    for memory in memories {
        let id = memory.id;
        let kind = memora_memory::store::name(memory.kind);
        let content = memory.content.clone();
        if memora_storage::sensitive(&content) {
            extracted.skipped_sensitive += 1;
            continue;
        }
        extracted.sources += 1;
        let node_kind = match memory.kind {
            memora_memory::Kind::Constraint | memora_memory::Kind::ClosedNegative => NodeKind::Rule,
            memora_memory::Kind::Procedural => NodeKind::Workflow,
            _ => NodeKind::Decision,
        };
        let approved = memory.approved_for_knowledge(now);
        let effective = memory.effective_state(now);
        let name = clip(&content, 80);
        let digest = content_digest(&[&id.to_string(), &kind, &content, effective]);
        let node = Node {
            id: node_id_from(
                store.project(),
                node_kind,
                &format!("memory:{id}:{name}"),
                &format!("memory:{id}"),
            ),
            kind: node_kind,
            name,
            summary: clip(&content, 400),
            aliases: vec![format!("memory:{id}")],
            provenance: Provenance {
                source: format!("memory:{id}"),
                evidence: clip(&content, 240),
                scope: store.project().into(),
                modality: if approved {
                    Modality::Approved
                } else {
                    Modality::Hypothesis
                },
                confidence: if approved { 0.95 } else { 0.4 },
                review_state: if approved {
                    ReviewState::Approved
                } else {
                    ReviewState::Pending
                },
                origin: Origin::Memory,
            },
            digest,
            source_digest: effective.into(),
            memory_id: Some(id),
            symbol_id: None,
            path: None,
            updated_at: 0,
        };
        extracted.add_node(node);
    }
    Ok(())
}

fn read_symbols(
    store: &KnowledgeStore<'_>,
    extracted: &mut Extracted,
    operations: &[crate::discovery::Operation],
) -> Result<()> {
    let db = store.connection();
    let has_code: bool = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='code_symbol'",
            [],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if !has_code {
        return Ok(());
    }
    let mut stmt = db.prepare(
        // Domain evidence is independent of the general 400-symbol sample. Interleave files and
        // test/implementation slots (one test per four non-tests).
        "WITH anchors AS (
           SELECT c.caller AS id FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=?1 AND
             c.inference='closure_parameter'
           UNION
           SELECT c.target FROM code_call c JOIN code_symbol s ON s.id=c.caller
             JOIN code_file f ON f.id=s.file WHERE f.project=?1 AND c.target IS NOT NULL AND
             c.inference='closure_parameter'
         ), ranked AS (
           SELECT s.id,s.is_test, f.path,s.first_line,
             CASE WHEN a.id IS NOT NULL THEN 0
                  WHEN s.is_test AND EXISTS (SELECT 1 FROM code_call c JOIN anchors at ON c.target=at.id WHERE c.caller=s.id) THEN 1
                  ELSE 2 END AS priority,
             row_number() OVER (PARTITION BY f.id,s.is_test ORDER BY s.first_line,s.id) AS position
           FROM code_symbol s JOIN code_file f ON f.id=s.file
           LEFT JOIN anchors a ON a.id=s.id WHERE f.project=?1
         ), slots AS (
           SELECT id,is_test,priority,row_number() OVER (
              PARTITION BY is_test ORDER BY priority,position,path,first_line,id) AS slot FROM ranked
         )
         SELECT f.path, f.digest, s.name, s.qualified, s.kind, s.first_line, s.last_line,
                s.is_test, s.snippet, COALESCE(s.stable_id, '')
         FROM slots r JOIN code_symbol s ON r.id=s.id JOIN code_file f ON f.id=s.file
         WHERE s.id IN (SELECT value FROM json_each(?3))
            OR s.id IN (SELECT c.caller FROM code_call c JOIN code_symbol t ON t.id=c.caller
                WHERE t.is_test=1 AND c.target IN (SELECT value FROM json_each(?3)))
            OR s.id IN (SELECT id FROM slots ORDER BY slot * (1 + 3*is_test), is_test LIMIT ?2)
         ORDER BY r.slot * (1 + 3*r.is_test), r.is_test",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![
            store.project(),
            MAX_SYMBOLS as i64,
            serde_json::to_string(
                &operations
                    .iter()
                    .filter(|op| !op.candidates.is_empty()
                        || !op.diagnostics.is_empty()
                        || op
                            .facts
                            .iter()
                            .any(|f| matches!(f.kind.as_str(), "begin" | "write")))
                    .map(|op| op.row_id)
                    .collect::<Vec<_>>()
            )?
        ],
        |r| {
            Ok(SymbolRow {
                path: r.get(0)?,
                file_digest: r.get(1)?,
                name: r.get(2)?,
                qualified: r.get(3)?,
                kind: r.get(4)?,
                first_line: r.get(5)?,
                last_line: r.get(6)?,
                is_test: r.get::<_, i64>(7)? != 0,
                snippet: r.get(8)?,
                stable_id: r.get(9)?,
            })
        },
    )?;
    for row in rows {
        let symbol = row?;
        if memora_storage::sensitive(&symbol.snippet) {
            extracted.skipped_sensitive += 1;
            continue;
        }
        extracted.sources += 1;
        let stable = if symbol.stable_id.is_empty() {
            format!(
                "compound-v1:{}:{}:{}",
                symbol.path, symbol.kind, symbol.qualified
            )
        } else {
            symbol.stable_id.clone()
        };
        let name = if symbol.qualified.is_empty() {
            &symbol.name
        } else {
            &symbol.qualified
        };
        let digest = content_digest(&[&stable, &symbol.file_digest, &symbol.snippet]);
        extracted.add_node(Node {
            id: node_id(store.project(), NodeKind::CodeSymbol, &stable),
            kind: NodeKind::CodeSymbol,
            name: name.clone(),
            summary: format!(
                "{} {} {}:{}-{}{}",
                symbol.kind,
                if symbol.qualified.is_empty() {
                    symbol.name.as_str()
                } else {
                    symbol.qualified.as_str()
                },
                symbol.path,
                symbol.first_line,
                symbol.last_line,
                if symbol.is_test { " test" } else { "" }
            ),
            aliases: vec![symbol.name, symbol.qualified, stable.clone()],
            provenance: Provenance {
                source: format!("code:{}:{}", symbol.path, symbol.first_line),
                evidence: clip(&symbol.snippet, 240),
                scope: store.project().into(),
                modality: Modality::Observed,
                confidence: 1.0,
                review_state: ReviewState::Approved,
                origin: Origin::StaticAnalysis,
            },
            digest,
            source_digest: symbol.file_digest,
            memory_id: None,
            symbol_id: Some(stable),
            path: Some(symbol.path),
            updated_at: 0,
        });
    }
    Ok(())
}

struct SymbolRow {
    path: String,
    file_digest: String,
    name: String,
    qualified: String,
    kind: String,
    first_line: i64,
    last_line: i64,
    is_test: bool,
    snippet: String,
    stable_id: String,
}

fn link_relations(project: &str, extracted: &mut Extracted) {
    let nodes: Vec<Node> = extracted.nodes.values().cloned().collect();
    let capabilities: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Capability)
        .cloned()
        .collect();
    let concepts: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Concept)
        .cloned()
        .collect();
    let rules: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Rule)
        .cloned()
        .collect();
    let decisions: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Decision)
        .cloned()
        .collect();
    let components: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Component)
        .cloned()
        .collect();
    let symbols: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::CodeSymbol)
        .cloned()
        .collect();
    let workflows: Vec<_> = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::Workflow)
        .cloned()
        .collect();

    for capability in &capabilities {
        for concept in &concepts {
            if mentions(&capability.summary, &concept.name)
                || mentions(&capability.name, &concept.name)
            {
                extracted.add_relation(heuristic_relation(
                    project,
                    RelationKind::UsesConcept,
                    capability,
                    concept,
                    0.62,
                ));
            }
        }
        for component in &components {
            if mentions(&capability.summary, &component.name)
                || mentions(&capability.provenance.evidence, &component.name)
            {
                extracted.add_relation(declared_or_heuristic(
                    project,
                    RelationKind::RealizedBy,
                    capability,
                    component,
                ));
            }
        }
        for symbol in &symbols {
            if mentions(&capability.name, &symbol.name)
                || mentions(&capability.summary, &symbol.name)
                || mentions(&capability.provenance.evidence, &symbol.name)
            {
                extracted.add_relation(declared_or_heuristic(
                    project,
                    RelationKind::RealizedBy,
                    capability,
                    symbol,
                ));
            }
        }
    }

    realize_capabilities(extracted);

    for workflow in &workflows {
        for symbol in &symbols {
            if mentions(&workflow.summary, &symbol.name) || mentions(&workflow.name, &symbol.name) {
                extracted.add_relation(heuristic_relation(
                    project,
                    RelationKind::RealizedBy,
                    workflow,
                    symbol,
                    0.5,
                ));
            }
        }
    }

    for rule in &rules {
        for symbol in &symbols {
            if mentions(&rule.summary, &symbol.name)
                || mentions(&rule.provenance.evidence, &symbol.name)
            {
                let kind = if symbol.summary.contains(" test") {
                    RelationKind::AssertedByTest
                } else {
                    RelationKind::EnforcedBy
                };
                extracted.add_relation(heuristic_relation(project, kind, rule, symbol, 0.58));
            }
        }
        for component in &components {
            if mentions(&rule.summary, &component.name) {
                extracted.add_relation(heuristic_relation(
                    project,
                    RelationKind::EnforcedBy,
                    rule,
                    component,
                    0.52,
                ));
            }
        }
    }

    for decision in &decisions {
        for target in rules
            .iter()
            .chain(components.iter())
            .chain(capabilities.iter())
        {
            if mentions(&decision.summary, &target.name) || mentions(&decision.name, &target.name) {
                extracted.add_relation(heuristic_relation(
                    project,
                    RelationKind::RationaleFor,
                    decision,
                    target,
                    0.6,
                ));
            }
        }
    }

    // Observed crate membership: a symbol realized by its owning component when the path matches.
    for component in &components {
        let marker = component.path.clone().unwrap_or_default();
        if marker.is_empty() {
            continue;
        }
        for symbol in &symbols {
            if symbol
                .path
                .as_deref()
                .is_some_and(|path| Path::new(path).starts_with(&marker))
            {
                extracted.add_relation(make_relation(
                    project,
                    RelationKind::RealizedBy,
                    &component.id,
                    &symbol.id,
                    format!("code:{}", symbol.path.clone().unwrap_or_default()),
                    format!("{} contains {}", component.name, symbol.name),
                    &symbol.source_digest,
                    Modality::Observed,
                    0.9,
                    ReviewState::Approved,
                    Origin::StaticAnalysis,
                ));
            }
        }
    }
}

fn realize_capabilities(extracted: &mut Extracted) {
    let components: Vec<_> = extracted
        .nodes
        .values()
        .filter(|n| n.kind == NodeKind::Component)
        .cloned()
        .collect();
    let symbols: Vec<_> = extracted
        .nodes
        .values()
        .filter(|n| n.kind == NodeKind::CodeSymbol)
        .cloned()
        .collect();
    let capability_ids: Vec<_> = extracted
        .nodes
        .values()
        .filter(|n| n.kind == NodeKind::Capability)
        .map(|n| n.id.clone())
        .collect();
    for id in capability_ids {
        let Some(capability) = extracted.nodes.get(&id).cloned() else {
            continue;
        };
        // A bullet mentioning multiple crates (possibly in a negative
        // statement) is not an explicit capability-to-implementation binding.
        if capability.provenance.modality != Modality::Declared {
            continue;
        }
        let realized = components.iter().any(|component| {
            mentions(&capability.summary, &component.name)
                || mentions(&capability.provenance.evidence, &component.name)
                || component
                    .aliases
                    .iter()
                    .any(|alias| mentions(&capability.summary, alias))
        }) || symbols.iter().any(|symbol| {
            mentions(&capability.summary, &symbol.name)
                || mentions(&capability.provenance.evidence, &symbol.name)
        });
        if !realized {
            continue;
        }
        if let Some(node) = extracted.nodes.get_mut(&id) {
            node.provenance.review_state = ReviewState::Approved;
            node.provenance.modality = Modality::Declared;
            node.provenance.confidence = 0.86;
            node.provenance.origin = Origin::ExplicitDeclaration;
        }
        let relation_ids: Vec<_> = extracted
            .relations
            .values()
            .filter(|relation| relation.kind == RelationKind::RealizedBy && relation.from_id == id)
            .map(|relation| relation.id.clone())
            .collect();
        for relation_id in relation_ids {
            if let Some(relation) = extracted.relations.get_mut(&relation_id) {
                relation.provenance.review_state = ReviewState::Approved;
                relation.provenance.modality = Modality::Declared;
                relation.provenance.confidence = 0.82;
                relation.provenance.origin = Origin::ExplicitDeclaration;
            }
        }
    }
}

fn declared_or_heuristic(project: &str, kind: RelationKind, from: &Node, to: &Node) -> Relation {
    let declared = from.provenance.modality == Modality::Declared
        && (from.provenance.evidence.contains(&to.name) || from.summary.contains(&to.name));
    if declared {
        make_relation(
            project,
            kind,
            &from.id,
            &to.id,
            from.provenance.source.clone(),
            format!("{} mentions {}", from.name, to.name),
            &from.source_digest,
            Modality::Declared,
            0.8,
            ReviewState::Approved,
            Origin::ExplicitDeclaration,
        )
    } else {
        heuristic_relation(project, kind, from, to, 0.57)
    }
}

fn heuristic_relation(
    project: &str,
    kind: RelationKind,
    from: &Node,
    to: &Node,
    confidence: f64,
) -> Relation {
    make_relation(
        project,
        kind,
        &from.id,
        &to.id,
        format!(
            "heuristic:{}:{}",
            from.provenance.source, to.provenance.source
        ),
        format!("{} ~ {}", clip(&from.summary, 80), clip(&to.name, 80)),
        &content_digest(&[&from.digest, &to.digest]),
        Modality::Hypothesis,
        confidence,
        ReviewState::Pending,
        Origin::StaticAnalysis,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_relation(
    project: &str,
    kind: RelationKind,
    from_id: &str,
    to_id: &str,
    source: String,
    evidence: String,
    source_digest: &str,
    modality: Modality,
    confidence: f64,
    review_state: ReviewState,
    origin: Origin,
) -> Relation {
    let digest = content_digest(&[kind.as_str(), from_id, to_id, &source, &evidence]);
    Relation {
        id: relation_id(project, kind, from_id, to_id, &source),
        kind,
        from_id: from_id.into(),
        to_id: to_id.into(),
        provenance: Provenance {
            source,
            evidence: clip(&evidence, 240),
            scope: project.into(),
            modality,
            confidence,
            review_state,
            origin,
        },
        digest,
        source_digest: source_digest.into(),
        updated_at: 0,
    }
}

#[allow(clippy::too_many_arguments)]
fn doc_node(
    project: &str,
    kind: NodeKind,
    name: &str,
    evidence: &str,
    rel: &str,
    digest: &str,
    line: usize,
    modality: Modality,
    review_state: ReviewState,
) -> Node {
    doc_node_from(
        project,
        kind,
        name,
        evidence,
        rel,
        digest,
        &format!("doc:{rel}:{line}"),
        modality,
        review_state,
    )
}

#[allow(clippy::too_many_arguments)]
fn doc_node_from(
    project: &str,
    kind: NodeKind,
    name: &str,
    evidence: &str,
    rel: &str,
    digest: &str,
    source: &str,
    modality: Modality,
    review_state: ReviewState,
) -> Node {
    let name = canonical_name(name);
    Node {
        id: node_id_from(project, kind, &name, source),
        kind,
        name: name.clone(),
        summary: clip(evidence, 400),
        aliases: vec![name.clone(), format!("format-source:{source}")],
        provenance: Provenance {
            source: source.into(),
            evidence: clip(evidence, 240),
            scope: project.into(),
            modality,
            confidence: if review_state == ReviewState::Approved {
                0.84
            } else {
                0.45
            },
            review_state,
            origin: if review_state == ReviewState::Approved {
                Origin::ExplicitDeclaration
            } else {
                Origin::StaticAnalysis
            },
        },
        digest: if kind == NodeKind::Capability && modality == Modality::Hypothesis {
            content_digest(&[kind.as_str(), &name, evidence, digest, "hypothesis"])
        } else {
            content_digest(&[kind.as_str(), &name, evidence, digest])
        },
        source_digest: digest.into(),
        memory_id: None,
        symbol_id: None,
        path: Some(rel.into()),
        updated_at: 0,
    }
}

fn capability_from_binding(
    project: &str,
    line: &str,
    rel: &str,
    digest: &str,
    line_no: usize,
) -> Option<Node> {
    let bullet = line.starts_with('-') || line.starts_with('*');
    if !bullet {
        return None;
    }
    let token = concept_name(line)?;
    let looks_like_component = token.contains("memora")
        || token.contains('/')
        || token.contains("::")
        || line.contains("crates/");
    if !looks_like_component {
        return None;
    }
    let name = clip(strip_bullet(line), 120);
    if name.len() < 8 {
        return None;
    }
    Some(doc_node(
        project,
        NodeKind::Capability,
        &name,
        line,
        rel,
        digest,
        line_no,
        Modality::Hypothesis,
        ReviewState::Pending,
    ))
}

fn component_node(project: &str, name: &str, path: &str, digest: &str, summary: &str) -> Node {
    Node {
        id: node_id(project, NodeKind::Component, name),
        kind: NodeKind::Component,
        name: name.into(),
        summary: summary.into(),
        aliases: vec![name.into(), path.into()],
        provenance: Provenance {
            source: format!("crate:{path}"),
            evidence: format!("{path} declares {name}"),
            scope: project.into(),
            modality: Modality::Observed,
            confidence: 1.0,
            review_state: ReviewState::Approved,
            origin: Origin::StaticAnalysis,
        },
        digest: content_digest(&[name, path, digest]),
        source_digest: digest.into(),
        memory_id: None,
        symbol_id: None,
        path: Some(path.trim_end_matches("/Cargo.toml").into()),
        updated_at: 0,
    }
}

fn rejected_or_context_heading(heading: &str) -> bool {
    let lower = heading.to_ascii_lowercase();
    lower.contains("rejected")
        || lower.contains("alternative")
        || lower.contains("context")
        || heading.contains("备选")
        || heading.contains("替代方案")
        || heading.contains("否决")
        || heading.contains("背景")
        || heading.contains("上下文")
        || heading.contains("问题")
}

fn decision_heading(heading: &str) -> bool {
    let lower = heading.to_ascii_lowercase();
    lower.contains("decision")
        || heading.contains("决策")
        || heading.contains("决定")
        || heading.contains("裁决")
        || heading.contains("裁決")
        || lower.contains("adr")
}

fn promotes_decision_section(heading: &str) -> bool {
    !heading.is_empty() && decision_heading(heading) && !rejected_or_context_heading(heading)
}

fn classify_heading(heading: &str, adr: bool) -> (NodeKind, Modality, ReviewState) {
    if rejected_or_context_heading(heading) {
        return (NodeKind::Concept, Modality::Intended, ReviewState::Pending);
    }
    if adr && decision_heading(heading) {
        return (
            NodeKind::Decision,
            Modality::Declared,
            ReviewState::Approved,
        );
    }
    let lower = heading.to_ascii_lowercase();
    if lower.contains("workflow")
        || lower.contains("flow")
        || lower.contains("how it works")
        || heading.contains("流程")
        || heading.contains("步骤")
    {
        (
            NodeKind::Workflow,
            Modality::Declared,
            ReviewState::Approved,
        )
    } else if lower.contains("rule")
        || lower.contains("constraint")
        || heading.contains("规则")
        || heading.contains("约束")
    {
        (NodeKind::Rule, Modality::Declared, ReviewState::Approved)
    } else if lower.contains("decision") || heading.contains("决策") || lower.contains("adr") {
        (
            NodeKind::Decision,
            Modality::Declared,
            ReviewState::Approved,
        )
    } else if lower.contains("concept") || heading.contains("概念") {
        (NodeKind::Concept, Modality::Declared, ReviewState::Approved)
    } else if lower.contains("capability") || heading.contains("能力") {
        (
            NodeKind::Capability,
            Modality::Declared,
            ReviewState::Pending,
        )
    } else {
        (NodeKind::Concept, Modality::Intended, ReviewState::Pending)
    }
}

fn markdown_heading(line: &str) -> Option<String> {
    let trimmed = line.trim_start_matches('#').trim();
    if line.starts_with('#') && !trimmed.is_empty() {
        Some(trimmed.trim_matches('#').trim().to_string())
    } else {
        None
    }
}

fn strip_bullet(line: &str) -> &str {
    line.trim_start_matches(['-', '*', '>', ' ']).trim()
}

fn numbered_step(line: &str) -> Option<String> {
    let mut chars = line.chars();
    let mut saw_digit = false;
    while let Some(c) = chars.next() {
        if c.is_ascii_digit() {
            saw_digit = true;
            continue;
        }
        if saw_digit && (c == '.' || c == ')' || c == '、') {
            let rest = chars.as_str().trim();
            if rest.len() >= 3 {
                return Some(rest.to_string());
            }
        }
        break;
    }
    None
}

fn is_rule_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let bullet = line.starts_with('-') || line.starts_with('*') || line.starts_with('>');
    bullet
        && (lower.contains("must")
            || lower.contains("never")
            || lower.contains("do not")
            || line.contains("必须")
            || line.contains("不得")
            || line.contains("禁止")
            || line.contains("不能"))
}

fn is_concept_line(line: &str) -> bool {
    line.contains('`') && (line.contains(':') || line.contains('：') || line.starts_with('|'))
}

fn concept_name(line: &str) -> Option<String> {
    let start = line.find('`')?;
    let rest = &line[start + 1..];
    let end = rest.find('`')?;
    let name = rest[..end].trim();
    if name.len() >= 2 && name.len() <= 64 {
        Some(name.to_string())
    } else {
        None
    }
}

fn mentions(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.len() < 3 {
        return false;
    }
    let lower = haystack.to_lowercase();
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-');
    let needle = needle.to_lowercase();
    lower.match_indices(&needle).any(|(i, m)| {
        !lower[..i].chars().next_back().is_some_and(word)
            && !lower[i + m.len()..].chars().next().is_some_and(word)
    })
}

fn clip(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.len() <= max {
        return trimmed.to_string();
    }
    let mut end = max;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

fn relative(root: &Path, path: &Path) -> Result<String> {
    let rel = path.strip_prefix(root).unwrap_or(path);
    ensure!(
        rel.components().all(|c| matches!(c, Component::Normal(_))),
        "invalid relative path"
    );
    Ok(rel.to_string_lossy().replace('\\', "/"))
}

pub(crate) fn read_project_file(root: &Path, path: &Path) -> Result<Option<String>> {
    if !path.is_file() {
        return Ok(None);
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || meta.len() > MAX_FILE_BYTES {
        return Ok(None);
    }
    let canon_root = root.canonicalize()?;
    let canon = path.canonicalize()?;
    ensure!(canon.starts_with(&canon_root), "path escapes project");
    match fs::read_to_string(&canon) {
        Ok(text) => Ok(Some(text)),
        Err(_) => Ok(None),
    }
}

pub(crate) fn read_project_bytes(
    root: &Path,
    path: &Path,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>> {
    if !path.is_file() {
        return Ok(None);
    }
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || meta.len() > max_bytes {
        return Ok(None);
    }
    let canon_root = root.canonicalize()?;
    let canon = path.canonicalize()?;
    ensure!(canon.starts_with(&canon_root), "path escapes project");
    match fs::read(&canon) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(_) => Ok(None),
    }
}
