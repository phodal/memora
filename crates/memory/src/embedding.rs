//! Local Qwen3 retrieval. Only explicit indexing sends record text to loopback.
use crate::{
    MemoryStore,
    domain::sensitive,
    passage::{self, Passage},
    store::LIBRARY,
};
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::Serialize;
use std::collections::HashMap;

pub use memora_model::{
    Client, DIM, EmbeddingSpace, LEGACY_LLAMA_BACKEND, MODEL, Unit, client, client_with_timeout,
    encode, identify_backend, resolve_embedding_space,
};

/// Memory rows are keyed by the full embedding space, not just the backend
/// family: swapping GGUF weights on the same port (or verified/unverified
/// flipping) must not mix vector spaces, matching the code-side namespace
/// isolation. Rows written under the old family-only key (`llama.cpp` /
/// `onnxruntime`) simply stop matching and are rebuilt on the next explicit
/// embed.
pub fn space_backend_key(space: &EmbeddingSpace) -> String {
    let weights: String = space.weights[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("{}:{weights}", space.namespace_backend())
}

pub fn current_backend(db: &Connection) -> Result<String> {
    let port = crate::models::Settings::read(db)?.embedding;
    Ok(space_backend_key(&resolve_embedding_space(
        &client(2),
        port,
    )?))
}

const LEGACY_PREFIX_CHARS: usize = 640;
const EMBED_BATCH_SIZE: usize = 8;
const MAX_DENSE_PASSAGE_MATCHES: usize = 4;

#[derive(Serialize, Default)]
pub struct Coverage {
    pub indexed: usize,
    pub reused: usize,
    pub skipped: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct PassageMatch {
    pub passage: Passage,
    pub similarity: f32,
}

#[derive(Default)]
pub struct Matches {
    pub scores: HashMap<i64, f32>,
    pub passages: HashMap<i64, Vec<PassageMatch>>,
}

fn digest(content: &str) -> String {
    let hash = blake3::hash(content.as_bytes()).to_hex().to_string();
    // Existing short-record vectors were already computed over the full text.
    if content.chars().take(LEGACY_PREFIX_CHARS + 1).count() <= LEGACY_PREFIX_CHARS {
        hash
    } else {
        format!("passage-v1:{hash}")
    }
}

struct Pending {
    id: i64,
    digest: String,
    source: bool,
    passages: Vec<Passage>,
    content: String,
}

impl MemoryStore {
    pub fn embed(
        &mut self,
        history: bool,
        now: i64,
        mut progress: impl FnMut(usize, usize),
    ) -> Result<Coverage> {
        let mut report = Coverage::default();
        let mut pending = Vec::new();
        let backend = current_backend(&self.db)?;
        {
            let mut stmt=self.db.prepare(&format!("{LIBRARY} SELECT s.id,s.content,coalesce(e.digest,(SELECT digest FROM source_embedding WHERE document_id=s.id AND backend=?5 AND model=?3 AND s.status='source' LIMIT 1)),s.status='source' FROM scoped s LEFT JOIN embedding e ON e.memory_id=s.id AND e.model=?3 AND e.backend=?5 WHERE (?4 AND s.status='source') OR s.status='active' OR (s.status='pending' AND (?4 OR s.id IN(SELECT id FROM brief_item WHERE rank IS NOT NULL))) ORDER BY s.id"))?;
            let mut rows = stmt.query(params![self.project, now, MODEL, history, backend])?;
            while let Some(r) = rows.next()? {
                let content: String = r.get(1)?;
                if sensitive(&content) || content.trim().is_empty() {
                    report.skipped += 1;
                    continue;
                }
                let digest = digest(&content);
                if r.get::<_, Option<String>>(2)?.as_ref() == Some(&digest) {
                    report.reused += 1;
                    continue;
                }
                pending.push(Pending {
                    id: r.get(0)?,
                    source: r.get(3)?,
                    digest,
                    passages: passage::split(&content),
                    content,
                });
            }
        }
        let port = crate::models::Settings::read(&self.db)?.embedding;
        let agent = client(90);
        progress(0, pending.len());
        for records in pending.chunks(EMBED_BATCH_SIZE) {
            let texts = records
                .iter()
                .flat_map(|r| {
                    r.passages
                        .iter()
                        .map(|p| passage::scoring_text(&r.content, *p))
                })
                .collect::<Vec<_>>();
            let mut vectors = Vec::with_capacity(texts.len());
            for batch in texts.chunks(EMBED_BATCH_SIZE) {
                let texts = batch.iter().map(String::as_str).collect::<Vec<_>>();
                vectors.extend(encode(&agent, port, &texts)?);
            }
            let mut vectors = vectors.into_iter();
            // Publish only complete parent indexes. A failed inference leaves
            // the old index readable and completed batches reusable.
            let tx = self.db.transaction()?;
            for record in records {
                let vectors = vectors
                    .by_ref()
                    .take(record.passages.len())
                    .collect::<Vec<_>>();
                anyhow::ensure!(
                    vectors.len() == record.passages.len() && !vectors.is_empty(),
                    "incomplete memory embeddings"
                );
                if record.source {
                    tx.execute(
                        "DELETE FROM source_embedding WHERE document_id=? AND backend=?",
                        params![record.id, backend],
                    )?;
                    for (span, vector) in record.passages.iter().zip(vectors) {
                        tx.execute(
                            "INSERT INTO source_embedding VALUES(?,?,?,?,?,?,?)",
                            params![
                                record.id,
                                MODEL,
                                backend,
                                record.digest,
                                span.start as i64,
                                span.end as i64,
                                vector.bytes()
                            ],
                        )?;
                    }
                    report.indexed += 1;
                    continue;
                }
                tx.execute(
                    "DELETE FROM memory_passage_embedding WHERE memory_id=? AND backend=?",
                    params![record.id, backend],
                )?;
                tx.execute("INSERT OR REPLACE INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",params![record.id, MODEL, backend, record.digest, vectors[0].bytes()])?;
                if record.passages.len() > 1 {
                    for (span, vector) in record.passages.iter().zip(vectors) {
                        tx.execute("INSERT INTO memory_passage_embedding(memory_id,backend,start_byte,end_byte,digest,vector) VALUES(?,?,?,?,?,?)",params![record.id, backend.as_str(), span.start as i64,span.end as i64,record.digest,vector.bytes()])?;
                    }
                }
                report.indexed += 1;
            }
            anyhow::ensure!(vectors.next().is_none(), "unexpected memory embeddings");
            tx.commit()?;
            progress(report.indexed, pending.len());
        }
        Ok(report)
    }
}

/// Legacy callers (history browsing, inbox) retain parent-level scores.
pub fn scores(
    db: &Connection,
    project: &str,
    task: &str,
    now: i64,
    mixed: bool,
) -> Result<HashMap<i64, f32>> {
    Ok(matches(db, project, task, now, mixed)?.scores)
}

/// Use the best matching passage as the parent score and retain the most
/// relevant ranges for source-grounded context construction. Older databases
/// continue to use their original single record vectors until explicitly indexed.
pub fn matches(
    db: &Connection,
    project: &str,
    task: &str,
    now: i64,
    mixed: bool,
) -> Result<Matches> {
    if sensitive(task) || !may_have_vectors(db, project, mixed)? {
        return Ok(Matches::default());
    }
    let backend = current_backend(db)?;
    let scope = crate::repository::recall_scope(db, project)?;
    let mut stmt = db.prepare(&matches_sql(&scope))?;
    let args = params![project, now, MODEL, mixed, backend];
    if !stmt.exists(args)? {
        return Ok(Matches::default());
    }
    let prompt = format!(
        "Instruct: Given a task, retrieve relevant coding project memories and decisions.\nQuery: {}",
        task.chars().take(1024).collect::<String>()
    );
    let q = encode(
        &client(3),
        crate::models::Settings::read(db)?.embedding,
        &[&prompt],
    )?
    .remove(0);
    score_rows(stmt.query(args)?, &q)
}

// Resolving a backend can hash the entire weights file on a process's first
// request. Only skip that work when no index could contribute. This is an
// upper bound, never an authorization or vector-space check. Repository rules
// can come from another worktree, and mixed searches also use source documents.
fn may_have_vectors(db: &Connection, project: &str, mixed: bool) -> Result<bool> {
    if mixed
        && db
            .prepare_cached("SELECT 1 FROM source_embedding LIMIT 1")?
            .exists([])?
    {
        return Ok(true);
    }
    if !db
        .prepare_cached("SELECT 1 FROM embedding LIMIT 1")?
        .exists([])?
    {
        return Ok(false);
    }
    Ok(db
        .prepare_cached(
            "SELECT 1 FROM repository_memory
         UNION ALL
         SELECT 1 FROM memory m CROSS JOIN embedding e ON e.memory_id=m.id
         WHERE m.project=?1 AND (m.state='active' OR ?2) AND e.model=?3 LIMIT 1",
        )?
        .exists(params![project, mixed, MODEL])?)
}

fn matches_sql(scope: &str) -> String {
    format!(
        "{scope} SELECT s.id,p.start_byte,p.end_byte,coalesce(p.vector,e.vector)
         FROM embedding e CROSS JOIN scoped s ON s.id=e.memory_id
         LEFT JOIN memory_passage_embedding p ON p.memory_id=e.memory_id AND p.digest=e.digest AND p.backend=e.backend
         WHERE e.model=?3 AND e.backend=?5 AND (s.state='active' OR ?4)
           AND (s.status='active' OR (?4 AND s.status IN ('pending','source')))
         UNION ALL SELECT e.document_id,e.start_byte,e.end_byte,e.vector FROM source_embedding e
         JOIN source_document d ON d.id=e.document_id
         WHERE ?4 AND d.project=?1 AND e.model=?3 AND e.backend=?5
         AND EXISTS(SELECT 1 FROM source_record r WHERE r.document_id=d.id AND r.live)
         AND NOT EXISTS(SELECT 1 FROM memory m WHERE m.id=d.id AND m.state!='source')"
    )
}

fn score_rows(mut rows: rusqlite::Rows<'_>, q: &Unit) -> Result<Matches> {
    let mut result = Matches::default();
    while let Some(row) = rows.next()? {
        let id = row.get::<_, i64>(0)?;
        let Some(similarity) = q.similarity(row.get_ref(3)?.as_blob()?) else {
            continue;
        };
        result
            .scores
            .entry(id)
            .and_modify(|best| *best = best.max(similarity))
            .or_insert(similarity);
        if let (Some(start), Some(end)) =
            (row.get::<_, Option<i64>>(1)?, row.get::<_, Option<i64>>(2)?)
        {
            let passages = result.passages.entry(id).or_default();
            passages.push(PassageMatch {
                passage: Passage {
                    start: usize::try_from(start)?,
                    end: usize::try_from(end)?,
                },
                similarity,
            });
            passages.sort_by(|a, b| {
                b.similarity
                    .total_cmp(&a.similarity)
                    .then(a.passage.start.cmp(&b.passage.start))
            });
            passages.truncate(MAX_DENSE_PASSAGE_MATCHES);
        }
    }
    Ok(result)
}

/// Read only the newest full-text vectors per exact model namespace. This must
/// not resolve a model endpoint, even when a local service is configured.
pub fn cached_neighbors(
    db: &Connection,
    project: &str,
    claims: &[&crate::Memory],
) -> Result<std::collections::BTreeMap<usize, usize>> {
    use std::collections::BTreeMap;
    let positions: BTreeMap<_, _> = claims.iter().enumerate().map(|(i, m)| (m.id, i)).collect();
    let mut stmt = db.prepare(
        "SELECT m.id,e.backend,e.digest,e.vector FROM embedding e JOIN memory m ON m.id=e.memory_id
         WHERE m.project=? AND m.state='active' AND e.model=? AND length(e.vector)=?
         ORDER BY m.id DESC,e.backend LIMIT 512",
    )?;
    let mut rows = stmt.query(params![project, MODEL, (DIM * 4) as i64])?;
    let mut groups: BTreeMap<String, Vec<(usize, Unit)>> = BTreeMap::new();
    while let Some(r) = rows.next()? {
        let Some(&pos) = positions.get(&r.get(0)?) else {
            continue;
        };
        let backend: String = r.get(1)?;
        let Some((_, weights)) = backend.rsplit_once(':') else {
            continue;
        };
        if weights.len() != 16
            || !weights.bytes().all(|c| c.is_ascii_hexdigit())
            || weights == "0000000000000000"
        {
            continue;
        }
        let content = &claims[pos].content;
        if content.chars().take(LEGACY_PREFIX_CHARS + 1).count() > LEGACY_PREFIX_CHARS
            || digest(content) != r.get::<_, String>(2)?
        {
            continue;
        }
        let bytes: Vec<u8> = r.get(3)?;
        if let Ok(vector) = Unit::new(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|v| f32::from_le_bytes(*v))
                .collect(),
        ) {
            groups.entry(backend).or_default().push((pos, vector));
        }
    }
    let mut best = BTreeMap::<usize, (usize, f32)>::new();
    for group in groups.values() {
        for (i, (pos, vector)) in group.iter().enumerate() {
            for (other, previous) in group[i + 1..].iter().take(64) {
                if claims[*pos].kind != claims[*other].kind {
                    continue;
                }
                let score = vector
                    .values()
                    .iter()
                    .zip(previous.values())
                    .map(|(a, b)| a * b)
                    .sum::<f32>();
                if score >= 0.90 && best.get(pos).is_none_or(|(_, prior)| score > *prior) {
                    best.insert(*pos, (*other, score));
                }
            }
        }
    }
    Ok(best.into_iter().map(|(b, (a, _))| (b, a)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, Proposal, Review};

    fn vector(first: f32) -> Unit {
        let mut v = vec![0.; DIM];
        v[0] = first;
        Unit::new(v).unwrap()
    }

    fn add(store: &mut MemoryStore, content: &str, approve: bool) -> Result<i64> {
        let id = store.propose(
            "test",
            Proposal {
                kind: Kind::Episodic,
                content: content.into(),
                topic: None,
                replaces: None,
                valid_until: None,
            },
            1,
        )?;
        if approve {
            store.review(id, Review::Approve, "test", 2)?;
        }
        Ok(id)
    }

    fn stored(db: &Connection, project: &str, mixed: bool) -> Result<Matches> {
        let mut stmt = db.prepare(&matches_sql(crate::store::SCOPED))?;
        score_rows(
            stmt.query(params![project, 3, MODEL, mixed, LEGACY_LLAMA_BACKEND])?,
            &vector(1.),
        )
    }

    #[test]
    fn passage_scores_respect_review_scope_and_legacy_vectors() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", directory.path())?;
        let long = format!("{} target", "archival notes ".repeat(250));
        let active = add(&mut store, &long, true)?;
        let pending = add(&mut store, "pending target", false)?;
        let legacy = add(&mut store, "previously indexed target", true)?;
        let db = store.connection();
        for (id, digest) in [
            (active, "current"),
            (pending, "current"),
            (legacy, "legacy"),
        ] {
            db.execute(
                "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
                params![id, MODEL, LEGACY_LLAMA_BACKEND, digest, vector(-1.).bytes()],
            )?;
        }
        let span = *passage::split(&long).last().unwrap();
        db.execute(
            "INSERT INTO memory_passage_embedding(memory_id,backend,start_byte,end_byte,digest,vector) VALUES(?,?,?,?,?,?)",
            params![
                active,
                LEGACY_LLAMA_BACKEND,
                span.start as i64,
                span.end as i64,
                "current",
                vector(1.).bytes()
            ],
        )?;
        db.execute(
            "INSERT INTO memory_passage_embedding(memory_id,backend,start_byte,end_byte,digest,vector) VALUES(?,?,?,?,?,?)",
            params![legacy, LEGACY_LLAMA_BACKEND, 0_i64, 1_i64, "obsolete", vector(1.).bytes()],
        )?;
        let actual = stored(db, store.project(), false)?;
        assert_eq!(actual.scores[&active], 1.);
        assert_eq!(actual.passages[&active][0].passage, span);
        assert_eq!(actual.scores[&legacy], -1.);
        assert!(!actual.passages.contains_key(&legacy));
        assert!(!actual.scores.contains_key(&pending));
        assert!(
            stored(db, store.project(), true)?
                .scores
                .contains_key(&pending)
        );
        assert!(stored(db, "other-project", true)?.scores.is_empty());
        store.review(active, Review::Revoke, "test", 3)?;
        assert!(
            !stored(store.connection(), store.project(), false)?
                .scores
                .contains_key(&active)
        );
        assert_eq!(digest("short"), blake3::hash(b"short").to_hex().as_str());
        assert!(digest(&long).starts_with("passage-v1:"));
        Ok(())
    }

    #[test]
    fn stored_rows_from_another_backend_are_not_scored() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", directory.path())?;
        let id = add(&mut store, "backend isolation target", true)?;
        store.connection().execute(
            "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
            params![id, MODEL, "onnxruntime", "current", vector(1.).bytes()],
        )?;
        assert!(
            stored(store.connection(), store.project(), false)?
                .scores
                .is_empty()
        );
        store.connection().execute(
            "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
            params![
                id,
                MODEL,
                LEGACY_LLAMA_BACKEND,
                "current",
                vector(-1.).bytes()
            ],
        )?;
        assert_eq!(
            stored(store.connection(), store.project(), false)?.scores[&id],
            -1.
        );
        Ok(())
    }

    #[test]
    fn space_key_isolates_weights_and_verification() {
        let a = EmbeddingSpace::managed_llama([1; 32]);
        let b = EmbeddingSpace::managed_llama([2; 32]);
        assert_ne!(space_backend_key(&a), space_backend_key(&b));
        assert_eq!(space_backend_key(&a), space_backend_key(&a.clone()));
        assert!(space_backend_key(&a).starts_with("llama.cpp:"));
    }

    #[test]
    fn empty_or_unindexed_targets_do_not_probe_a_model() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut store = MemoryStore::open(":memory:", directory.path())?;
        let pending = add(&mut store, "index me", false)?;
        let db = store.connection();
        // Any call to Settings::read would fail.
        db.execute(
            "INSERT OR REPLACE INTO local_models VALUES(1,'invalid')",
            [],
        )?;
        assert!(
            matches(db, store.project(), "task", 3, true)?
                .scores
                .is_empty()
        );
        db.execute(
            "INSERT INTO embedding(memory_id,model,backend,digest,vector) VALUES(?,?,?,?,?)",
            params![
                pending,
                MODEL,
                LEGACY_LLAMA_BACKEND,
                "a",
                vector(1.).bytes()
            ],
        )?;
        assert!(
            matches(db, store.project(), "task", 3, false)?
                .scores
                .is_empty()
        );
        assert!(matches(db, "other", "task", 3, true)?.scores.is_empty());
        assert!(matches(db, store.project(), "task", 3, true).is_err());
        store.review(pending, Review::Approve, "test", 2)?;
        let db = store.connection();
        assert!(may_have_vectors(db, store.project(), false)?);
        // A reviewed repository rule may be visible from a different worktree.
        db.execute("INSERT INTO repository_memory VALUES(?,'repo')", [pending])?;
        assert!(may_have_vectors(db, "other", false)?);
        Ok(())
    }

    #[test]
    fn sensitive_queries_skip_backend_probe() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = MemoryStore::open(":memory:", directory.path())?;
        let matches = matches(
            store.connection(),
            store.project(),
            "ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            3,
            false,
        )?;
        assert!(matches.scores.is_empty());
        Ok(())
    }
}
