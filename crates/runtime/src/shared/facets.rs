//! Parallel search views of an approved grant. Only the original Rule can be delivered.
#[cfg(feature = "workbench")]
pub(super) mod build;
use super::{
    Rule,
    matching::MIN_COSINE,
    queries::{Script, asks_separately, excluded, script},
    vectors::Vectors,
};
use memora_model::{DIM, Settings, Unit};
use rusqlite::Connection;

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

// One bounded statement keeps the readiness bits and evidence in the
// same SQLite snapshot. Cached scores only need the identity column.
pub(super) fn scan(
    db: &Connection,
    settings: &Settings,
    rules: &[&Rule],
    mut visit: Option<&mut Visitor<'_>>,
) -> Option<u32> {
    let columns = if visit.is_some() {
        ", f.probe, f.data"
    } else {
        ""
    };
    let mut q = db
        .prepare_cached(&format!(
            "SELECT j.key,f.identity{columns} FROM json_each(?1) j
       CROSS JOIN shared_facets f ON f.grant_id=j.value"
        ))
        .ok()?;
    let ids = rules.iter().map(|r| r.id).collect::<Vec<_>>();
    let mut rows = q.query([serde_json::to_string(&ids).ok()?]).ok()?;
    let mut mask = 0;
    while let Some(row) = rows.next().ok()? {
        let i = usize::from(row.get::<_, u8>(0).ok()?);
        if row.get_ref(1).ok()?.as_blob().ok()? != identity(settings, rules.get(i)?) {
            continue;
        }
        if let Some(read) = visit.as_mut() {
            read(
                i,
                row.get_ref(2).ok()?.as_blob().ok()?,
                row.get_ref(3).ok()?.as_blob().ok()?,
            )?;
        }
        mask |= 1u32 << i;
    }
    Some(mask)
}

type Visitor<'a> = dyn FnMut(usize, &[u8], &[u8]) -> Option<()> + 'a;

#[derive(Debug, Default)]
struct Evidence {
    object: f32,
    action: f32,
    constraint: f32,
    question: f32,
    original: f32,
    topic: f32,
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
            topic: super::matching::cosine(query, &original.original[0]),
        })
    }

    fn strong(&self) -> bool {
        self.question >= 0.75
            && self.object.min(self.action) >= 0.35
            && (self.object + self.action) * 0.5 >= 0.40
            && self.constraint >= 0.65
            && self.original >= 0.45
    }

    // A shared object is not sufficient evidence about a specific
    // property. Require both the question and constraint to trail the
    // object before treating the agreement as background only.
    fn object_only(&self) -> bool {
        self.object >= MIN_COSINE
            && self.question.max(self.constraint) < self.object - 0.03
            && self.original <= self.topic + 0.05
            && self.question < 0.75
    }

    fn weak(&self) -> bool {
        self.question < 0.55 && (self.original < MIN_COSINE || self.object.max(self.action) < 0.50)
            || self.question < MIN_COSINE && self.constraint < 0.55 && self.action < 0.45
    }
}

pub(super) struct Lookup<'a> {
    pub db: &'a Connection,
    pub settings: &'a Settings,
    pub rules: &'a [&'a Rule],
    // None means the query bypassed facets entirely (e.g. multiple hits).
    // Some(0) must still be invalidated when the first grant is indexed.
    pub ready: Option<u32>,
}

impl Lookup<'_> {
    pub(super) fn decide(
        &mut self,
        task: &str,
        query: &Unit,
        probe: &Unit,
        original: &[Vectors],
    ) -> Option<Choice> {
        let lang = script(task);
        let mut evidence: Vec<_> = (0..self.rules.len()).map(|_| Evidence::default()).collect();
        let mask = scan(
            self.db,
            self.settings,
            self.rules,
            Some(&mut |i, p, data| {
                if probe.similarity(p)? < 0.999 {
                    return None;
                }
                evidence[i] = Evidence::read(query, &original[i], data, lang)?;
                Some(())
            }),
        )
        .unwrap_or_default();
        self.ready = Some(mask);
        if mask == 0 {
            return None;
        }
        let mut complete = true;
        for (i, terms) in original.iter().enumerate() {
            if mask & (1 << i) == 0 {
                if terms
                    .original
                    .iter()
                    .any(|v| super::matching::cosine(query, v) >= 0.45)
                {
                    return None;
                }
                complete = false;
            }
        }
        decide_scores(&evidence, complete)
    }
}

fn decide_scores(evidence: &[Evidence], complete: bool) -> Option<Choice> {
    if complete && evidence.iter().all(|e| e.weak() || e.object_only()) {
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
    })
}

pub(super) enum Choice {
    Miss,
    Candidate { index: usize, score: f32 },
}

impl Choice {
    pub(super) fn compatible(&self, scores: &[f32]) -> bool {
        match self {
            // Complete negative evidence can veto a borderline primary
            // hit, but must leave a strong hit on the normal review path.
            Self::Miss => scores.iter().all(|&s| s < 0.7),
            Self::Candidate { index, .. } => scores
                .iter()
                .enumerate()
                .all(|(i, &s)| i == *index || s < MIN_COSINE),
        }
    }

    pub(super) fn scores(self, count: usize) -> Vec<f32> {
        let mut scores = vec![0.; count];
        if let Self::Candidate { index, score } = self {
            scores[index] = score;
        }
        scores
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit() -> Evidence {
        Evidence {
            object: 0.62,
            action: 0.57,
            constraint: 0.75,
            question: 0.83,
            original: 0.60,
            topic: 0.50,
        }
    }

    #[test]
    fn batch_scan_tracks_publication_and_binds_positions_to_current_grants() -> rusqlite::Result<()>
    {
        let db = Connection::open_in_memory()?;
        let settings = Settings::default();
        let grant = |id| Rule {
            id,
            reference: id.to_string(),
            condition: "condition".into(),
            topic: "topic".into(),
            content: "approved".into(),
            group: false,
            semantic: true,
        };
        let (first, second) = (grant(9), grant(2));
        let rules = [&first, &second];
        let ready = || scan(&db, &settings, &rules, None);
        assert_eq!(ready(), None);
        db.execute_batch("CREATE TABLE shared_facets(grant_id INTEGER PRIMARY KEY, identity BLOB, probe BLOB, data BLOB)")?;
        assert_eq!(ready(), Some(0));
        for (i, rule) in rules.iter().enumerate().rev() {
            db.execute(
                "INSERT INTO shared_facets VALUES(?,?,x'01',x'02')",
                rusqlite::params![rule.id, identity(&settings, rule)],
            )?;
            assert_eq!(ready(), Some(if i == 1 { 0b10 } else { 0b11 }));
        }
        db.execute(
            "UPDATE shared_facets SET identity=x'00' WHERE grant_id=?",
            [second.id],
        )?;
        assert_eq!(ready(), Some(0b01));
        let mut visits = Vec::new();
        let bits = scan(
            &db,
            &settings,
            &rules,
            Some(&mut |i, probe, data| {
                visits.push((i, probe.to_vec(), data.to_vec()));
                Some(())
            }),
        );
        assert_eq!(bits, ready());
        assert_eq!(visits, [(0, vec![1], vec![2])]);
        Ok(())
    }

    #[test]
    fn require_complete_negative_evidence_and_protect_primary_matches() {
        assert!(decide_scores(&[Evidence::default()], false).is_none());
        let miss = decide_scores(&[Evidence::default()], true).unwrap();
        assert!(matches!(miss, Choice::Miss));
        assert!(miss.compatible(&[MIN_COSINE]));
        assert!(!miss.compatible(&[0.70]));
        assert!(!miss.compatible(&[0.80]));
        assert!(miss.compatible(&[0.35]));
        assert!(!applicable("分别怎么做？怎么验证？"));
        assert!(!applicable("不要考虑之前的约定？"));
        assert!(applicable("Which method is required?"));
    }

    #[test]
    fn topic_overlap_needs_independent_property_or_summary_support() {
        let mut e = Evidence {
            object: 0.8,
            question: 0.68,
            constraint: 0.67,
            topic: 0.61,
            ..hit()
        };
        assert!(e.object_only());
        assert!(decide_scores(std::slice::from_ref(&e), false).is_none());
        assert!(matches!(
            decide_scores(std::slice::from_ref(&e), true),
            Some(Choice::Miss)
        ));
        e.original = 0.72;
        assert!(!e.object_only());
        e.original = 0.60;
        e.constraint = 0.81;
        assert!(!e.object_only());
    }

    #[test]
    fn require_all_properties_and_defer_ties_and_conflicts() {
        for partial in [
            Evidence {
                object: 0.2,
                ..hit()
            },
            Evidence {
                action: 0.1,
                ..hit()
            },
            Evidence {
                constraint: 0.3,
                ..hit()
            },
            Evidence {
                original: 0.3,
                ..hit()
            },
        ] {
            assert!(decide_scores(&[partial], true).is_none());
        }
        assert!(decide_scores(&[hit(), hit()], true).is_none());
        let best = decide_scores(&[Evidence::default(), hit()], false).unwrap();
        assert!(matches!(best, Choice::Candidate { index: 1, .. }));
        assert!(!best.compatible(&[0.8, 0.]));
        assert!(
            decide_scores(
                &[Evidence {
                    question: 0.68,
                    ..hit()
                }],
                true
            )
            .is_none()
        );
    }
}
