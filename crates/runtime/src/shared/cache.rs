//! Scores only, local to a single open service. Authorization, selection,
//! delivery checks and receipts must still run on every request.
use super::{Channel, Rule};
use std::{
    cell::RefCell,
    collections::VecDeque,
    time::{Duration, Instant},
};

const CAPACITY: usize = 64;
const TTL: Duration = Duration::from_secs(30);

struct Entry {
    key: blake3::Hash,
    created: Instant,
    scores: Vec<f32>,
    checked_pair: bool,
    ready: Option<u32>,
}

#[derive(Default)]
pub(crate) struct ScoreCache(RefCell<VecDeque<Entry>>);

// All eligible rules, including exact matches and disputed alternatives,
// affect which scores are computed and their order. Never store raw tasks.
pub(super) fn key(
    project: &str,
    channel: Channel,
    rules: &[Rule],
    task: &str,
    settings: &memora_model::Settings,
) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    h.update(&settings.embedding.to_le_bytes());
    h.update(&settings.rerank.to_le_bytes());
    h.update(&settings.chat.to_le_bytes());
    field(&mut h, &settings.model);
    fn field(h: &mut blake3::Hasher, s: &str) {
        h.update(&s.len().to_le_bytes());
        h.update(s.as_bytes());
    }
    field(&mut h, project);
    field(&mut h, channel.name());
    field(&mut h, task);
    for r in rules {
        h.update(&r.id.to_le_bytes());
        h.update(&[r.semantic as u8, r.group as u8]);
        field(&mut h, &r.reference);
        field(&mut h, &r.topic);
        field(&mut h, &r.condition);
        field(&mut h, &r.content);
    }
    h.finalize()
}

impl ScoreCache {
    pub(super) fn get(&self, key: blake3::Hash) -> Option<(Vec<f32>, bool, Option<u32>)> {
        let mut entries = self.0.borrow_mut();
        while entries.front().is_some_and(|e| e.created.elapsed() >= TTL) {
            entries.pop_front();
        }
        entries
            .iter()
            .find(|e| e.key == key)
            .map(|e| (e.scores.clone(), e.checked_pair, e.ready))
    }

    pub(super) fn insert(
        &self,
        key: blake3::Hash,
        scores: &[f32],
        checked_pair: bool,
        ready: Option<u32>,
    ) {
        let mut entries = self.0.borrow_mut();
        entries.retain(|entry| entry.key != key);
        if entries.len() == CAPACITY {
            entries.pop_front();
        }
        entries.push_back(Entry {
            key,
            created: Instant::now(),
            scores: scores.to_vec(),
            checked_pair,
            ready,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memora_model::Settings;

    #[test]
    fn scores_are_bounded_and_hits_do_not_renew_the_deadline() {
        let cache = ScoreCache::default();
        let first = blake3::hash(&[0]);
        cache.insert(first, &[0.], true, None);
        assert_eq!(cache.get(first), Some((vec![0.], true, None)));
        cache.0.borrow_mut()[0].created -= TTL;
        assert!(cache.get(first).is_none());
        for i in 0..=CAPACITY {
            cache.insert(blake3::hash(&[i as u8]), &[0.8], false, None);
        }
        assert_eq!(cache.0.borrow().len(), CAPACITY);
        assert!(cache.get(first).is_none());
        assert_eq!(
            cache.get(blake3::hash(&[1])),
            Some((vec![0.8], false, None))
        );
    }

    #[test]
    fn publication_replaces_the_previous_readiness_mask() {
        let cache = ScoreCache::default();
        let key = blake3::hash(b"query");
        cache.insert(key, &[0.0], false, Some(0));
        cache.insert(key, &[0.9], false, Some(1));
        assert_eq!(cache.get(key), Some((vec![0.9], false, Some(1))));
        assert_eq!(cache.0.borrow().len(), 1);
    }

    #[test]
    fn score_keys_bind_the_complete_ordered_policy_and_model_endpoints() {
        let settings = Settings::default();
        let rule = |id: i64| Rule {
            id,
            reference: id.to_string(),
            condition: "trigger".into(),
            topic: "scope".into(),
            content: "action".into(),
            group: false,
            semantic: true,
        };
        let mut rules = [rule(1), rule(2)];
        let make = |r: &[Rule]| key("p", Channel::Mcp, r, "task", &settings);
        let base = make(&rules);
        assert_ne!(base, key("p", Channel::Cli, &rules, "task", &settings));
        assert_ne!(base, key("q", Channel::Mcp, &rules, "task", &settings));
        assert_ne!(base, key("p", Channel::Mcp, &rules, "task ", &settings));
        for other in [
            Settings {
                rerank: 1,
                ..Default::default()
            },
            Settings {
                embedding: 1,
                ..Default::default()
            },
        ] {
            assert_ne!(base, key("p", Channel::Mcp, &rules, "task", &other));
        }
        assert_ne!(base, make(&rules[..1]));
        rules.swap(0, 1);
        assert_ne!(base, make(&rules));
        for changed in [
            Rule {
                semantic: false,
                ..rule(2)
            },
            Rule {
                group: true,
                ..rule(2)
            },
            Rule {
                topic: "other".into(),
                ..rule(2)
            },
            Rule {
                reference: "new".into(),
                ..rule(2)
            },
            Rule {
                condition: "different".into(),
                ..rule(2)
            },
            Rule {
                content: "revised".into(),
                ..rule(2)
            },
        ] {
            assert_ne!(base, make(&[rule(1), changed]));
        }
    }
}
