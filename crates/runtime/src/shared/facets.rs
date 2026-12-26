//! Parallel search views of an approved grant. Only the original Rule can be delivered.
#[cfg(feature = "workbench")]
pub(super) mod build;
use super::{
    Rule,
    matching::MIN_COSINE,
    queries::{Script, asks_separately, excluded, script},
    vectors::Vectors,
};
use memora_model::{DIM, LlamaRerank, Rerank, Settings, Unit};
use rusqlite::{Connection, params};

const WIDTH: usize = 4;
const BYTES: usize = DIM * 4;
const FORMAT: &str = "parallel-keys-v1";

fn identity(settings: &Settings, r: &Rule) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(&settings.embedding.to_le_bytes());
    h.update(&settings.chat.to_le_bytes());
    for s in [
        FORMAT,
        memora_model::MODEL,
        &settings.model,
        &r.condition,
        &r.content,
    ] {
        h.update(&s.len().to_le_bytes());
        h.update(s.as_bytes());
    }
    *h.finalize().as_bytes()
}

// Never use the absence of an unfinished index as negative evidence.
pub(super) fn applicable(task: &str) -> bool {
    let Some(body) = task.trim().strip_suffix(['?', '？']) else {
        return false;
    };
    script(body) != Script::Other
        && !body.contains(['?', '？', '。', '!', '！', ';', '；', '\n'])
        && !excluded(body)
        && !asks_separately(body)
}

// A publication between two identical MCP calls must invalidate the old
// result. The ordered grant IDs and references are in the caller's key.
pub(super) fn ready(db: &Connection, settings: &Settings, rules: &[&Rule]) -> u32 {
    let Ok(mut q) =
        db.prepare_cached("SELECT 1 FROM shared_facets WHERE grant_id=? AND identity=?")
    else {
        return 0;
    };
    let mut mask = 0;
    for (i, r) in rules.iter().enumerate() {
        if q.exists(params![r.id, identity(settings, r)])
            .unwrap_or(false)
        {
            mask |= 1u32 << i;
        }
    }
    mask
}

#[derive(Debug, Default)]
struct Evidence {
    object: f32,
    action: f32,
    constraint: f32,
    question: f32,
    original: f32,
}

impl Evidence {
    fn read(query: &Unit, original: &Vectors, bytes: &[u8], lang: Script) -> Option<Self> {
        if bytes.len() != 2 * WIDTH * BYTES {
            return None;
        }
        let start = if lang == Script::Han { 0 } else { WIDTH };
        let mut scores = [0.; WIDTH];
        for (i, slot) in scores.iter_mut().enumerate() {
            let offset = (start + i) * BYTES;
            *slot = query.similarity(&bytes[offset..offset + BYTES])?;
        }
        let [object, action, constraint, question] = scores;
        Some(Self {
            object,
            action,
            constraint,
            question,
            original: super::matching::cosine(query, &original.original[2]),
        })
    }

    fn strong(&self) -> bool {
        self.question >= 0.65
            && self.object.min(self.action) >= 0.35
            && (self.object + self.action) * 0.5 >= 0.40
            && self.constraint >= 0.50
            && self.original >= 0.45
    }

    fn weak(&self) -> bool {
        self.question < 0.55 && (self.original < MIN_COSINE || self.object.max(self.action) < 0.50)
            || self.question < MIN_COSINE && self.constraint < 0.55 && self.action < 0.45
    }
}

pub(super) fn decide(
    db: &Connection,
    settings: &Settings,
    task: &str,
    rules: &[&Rule],
    query: &Unit,
    probe: &Unit,
    original: &[Vectors],
) -> Option<Choice> {
    let mut q = db
        .prepare_cached("SELECT probe,data FROM shared_facets WHERE grant_id=? AND identity=?")
        .ok()?;
    let mut evidence = Vec::with_capacity(rules.len());
    let mut complete = true;
    for (rule, terms) in rules.iter().zip(original) {
        let mut rows = q.query(params![rule.id, identity(settings, rule)]).ok()?;
        let Some(row) = rows.next().ok()? else {
            // A clearly distant untranslated candidate cannot break a strong
            // positive match. It still prevents a negative shortcut.
            if terms
                .original
                .iter()
                .any(|v| super::matching::cosine(query, v) >= 0.45)
            {
                return None;
            }
            complete = false;
            evidence.push(Evidence::default());
            continue;
        };
        if probe.similarity(row.get_ref(0).ok()?.as_blob().ok()?)? < 0.999 {
            return None;
        }
        evidence.push(Evidence::read(
            query,
            terms,
            row.get_ref(1).ok()?.as_blob().ok()?,
            script(task),
        )?);
    }
    decide_scores(&evidence, complete)
}

fn decide_scores(evidence: &[Evidence], complete: bool) -> Option<Choice> {
    if complete && evidence.iter().all(Evidence::weak) {
        return Some(Choice::Miss);
    }
    let (i, best) = evidence
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.question.total_cmp(&b.question))?;
    // Ambiguity and incomplete evidence stay on the bounded review path.
    if !best.strong()
        || evidence
            .iter()
            .enumerate()
            .any(|(j, e)| j != i && (e.strong() || best.question - e.question < 0.08))
    {
        return None;
    }
    Some(Choice::Candidate {
        index: i,
        score: best.question,
        verify: best.question < 0.72 || best.constraint < MIN_COSINE,
    })
}

pub(super) enum Choice {
    Miss,
    Candidate {
        index: usize,
        score: f32,
        verify: bool,
    },
}

impl Choice {
    pub(super) fn compatible(&self, scores: &[f32]) -> bool {
        match self {
            Self::Miss => scores.iter().all(|&s| s < 0.7),
            Self::Candidate { index, .. } => scores
                .iter()
                .enumerate()
                .all(|(i, &s)| i == *index || s < MIN_COSINE),
        }
    }

    pub(super) fn confirm(
        self,
        settings: &Settings,
        task: &str,
        rules: &[&Rule],
        start: std::time::Instant,
    ) -> anyhow::Result<Vec<f32>> {
        let mut scores = vec![0.; rules.len()];
        if let Self::Candidate {
            index,
            score,
            verify,
        } = self
        {
            if verify {
                // Validate the question against original evidence only. An
                // object match without the requested property is insufficient.
                let r = rules[index];
                let docs = [
                    r.content.clone(),
                    format!("{} — {}", r.condition, r.content),
                ];
                let budget = super::second::MAX_WAIT
                    .min(super::vectors::BUDGET.saturating_sub(start.elapsed()));
                anyhow::ensure!(!budget.is_zero(), "review deadline");
                let sent = std::time::Instant::now();
                let logits =
                    LlamaRerank::new(memora_model::client_with_timeout(budget), settings.rerank)
                        .rerank(task, &docs)?;
                anyhow::ensure!(sent.elapsed() <= budget, "late review");
                if logits.iter().all(|&x| x < -4.5) {
                    return Ok(scores);
                }
            }
            scores[index] = score;
        }
        Ok(scores)
    }
}
