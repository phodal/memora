//! Shared evidence providers backing `task`, `task_evidence`, and `context_pack`.
//! Each provider encapsulates source-local retrieval and freshness checks while
//! leaving output projection and shared budget packing to the caller.
use crate::MemoraService;
use anyhow::Result;
#[cfg(feature = "code")]
use memora_context::RetrievalRequest;
use memora_context::{
    PackRequest,
    session::{SessionHit, SessionQuery},
};
use memora_knowledge::Node;
#[cfg(feature = "code")]
use memora_memory::{Memory, Strength, passage::Passage};

pub(crate) use memora_context::evidence::EvidenceProvider;

pub(crate) fn content_digest(text: &str) -> String {
    format!("blake3:{}", blake3::hash(text.as_bytes()).to_hex())
}

#[cfg(feature = "code")]
pub(crate) struct ApprovedMemoryHit {
    pub(crate) record: Memory,
    pub(crate) content: String,
    pub(crate) passages: Vec<Passage>,
    pub(crate) content_digest: String,
    pub(crate) strength: Option<Strength>,
}

#[cfg(feature = "code")]
pub(crate) struct ApprovedMemoryQuery<'a> {
    pub(crate) query: &'a str,
    pub(crate) budget_bytes: usize,
    pub(crate) files: &'a [String],
    pub(crate) symbols: &'a [String],
    pub(crate) load_strength: bool,
}

#[cfg(feature = "code")]
pub(crate) struct ApprovedMemoryResult {
    pub hits: Vec<ApprovedMemoryHit>,
    pub has_local_candidate: bool,
    pub conflicts: Vec<String>,
}

#[cfg(feature = "code")]
pub(crate) struct ApprovedMemoryProvider;

#[cfg(feature = "code")]
impl EvidenceProvider<MemoraService> for ApprovedMemoryProvider {
    type Query<'a> = ApprovedMemoryQuery<'a>;
    type Output = ApprovedMemoryResult;

    fn retrieve(
        &self,
        service: &MemoraService,
        q: Self::Query<'_>,
        now: i64,
    ) -> Result<Self::Output> {
        let mut request = RetrievalRequest::new(q.query, q.budget_bytes);
        request.files = q.files.to_vec();
        request.symbols = q.symbols.to_vec();
        let (recall, records) = service.deliver_with_sources(&request, now)?;
        let mut hits = Vec::with_capacity(records.len());
        for record in records {
            if !service.matches_active(record.id, &record.content, now)? {
                continue;
            }
            let Some(content) = recall.memory_content(record.id, &record.content) else {
                continue;
            };
            let passages = recall.passages_for(record.id).to_vec();
            let strength = if q.load_strength {
                Some(Strength::load(
                    service.connection(),
                    service.project(),
                    record.id,
                )?)
            } else {
                None
            };
            let digest = content_digest(&record.content);
            hits.push(ApprovedMemoryHit {
                record,
                content,
                passages,
                content_digest: digest,
                strength,
            });
        }
        Ok(ApprovedMemoryResult {
            hits,
            conflicts: recall.conflicts,
            has_local_candidate: !recall.selected.is_empty()
                || !recall.over_budget.is_empty()
                || !recall.withheld.is_empty(),
        })
    }
}

pub(crate) struct SessionEvidenceQuery<'a> {
    pub(crate) query: &'a str,
    pub(crate) limit: u32,
    pub(crate) exclude_ids: &'a [i64],
}

pub(crate) struct SessionEvidenceProvider;

impl EvidenceProvider<MemoraService> for SessionEvidenceProvider {
    type Query<'a> = SessionEvidenceQuery<'a>;
    type Output = Vec<SessionHit>;

    fn retrieve(
        &self,
        service: &MemoraService,
        q: Self::Query<'_>,
        now: i64,
    ) -> Result<Self::Output> {
        let mut query = SessionQuery::new(q.query);
        query.limit = q.limit;
        let items = service
            .engine()
            .search_sessions(&query, now)?
            .items
            .into_iter()
            .filter(|hit| !q.exclude_ids.contains(&hit.id))
            .collect();
        Ok(items)
    }
}

pub(crate) struct DomainEvidenceQuery<'a> {
    pub(crate) query: &'a str,
    pub(crate) include_code: bool,
    pub(crate) include_memory: bool,
    pub(crate) symbols: &'a [String],
    pub(crate) current_only: bool,
}

pub(crate) struct DomainEvidenceProvider;

impl EvidenceProvider<MemoraService> for DomainEvidenceProvider {
    type Query<'a> = DomainEvidenceQuery<'a>;
    type Output = (i64, Vec<Node>);

    fn retrieve(
        &self,
        service: &MemoraService,
        q: Self::Query<'_>,
        now: i64,
    ) -> Result<Self::Output> {
        let revision = service.knowledge()?.revision()?;
        if revision == 0 {
            return Ok((0, Vec::new()));
        }
        let mut request = PackRequest::new(q.query);
        request.include_code = q.include_code;
        request.include_memory = q.include_memory;
        request.symbols = q.symbols.to_vec();
        let engine = service.engine();
        let nodes = if q.current_only {
            engine.domain_matches_current(&request, now)?
        } else {
            engine.domain_matches(&request, now)?
        };
        Ok((revision, nodes))
    }
}

#[cfg(feature = "code")]
pub(crate) struct HistoryEvidenceQuery<'a> {
    pub(crate) query: &'a str,
    pub(crate) head: &'a str,
    pub(crate) semantic: bool,
}

#[cfg(feature = "code")]
pub(crate) struct HistoryEvidenceProvider;

#[cfg(feature = "code")]
impl EvidenceProvider<MemoraService> for HistoryEvidenceProvider {
    type Query<'a> = HistoryEvidenceQuery<'a>;
    type Output = Vec<memora_code::Lineage>;

    fn retrieve(
        &self,
        service: &MemoraService,
        q: Self::Query<'_>,
        _now: i64,
    ) -> Result<Self::Output> {
        let engine = service.engine();
        let index = engine.code_index();
        let mut commits = index.lineage(q.head)?;
        if q.semantic {
            index.rank_lineage(&mut commits, q.query);
        }
        Ok(commits)
    }
}
