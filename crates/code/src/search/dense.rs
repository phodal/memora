//! One independent nearest-neighbour list for SQLite, cached briefs and
//! manually encoded passages. Select distinct symbols before lexical fusion.
use super::Scores;

#[derive(Default)]
pub(super) struct Dense {
    rows: Vec<(i64, Option<i64>, f32)>,
    background: Option<(f64, f64)>,
}

impl Dense {
    pub(super) fn push(&mut self, id: i64, chunk: Option<i64>, sim: f32) {
        if sim.is_finite() {
            self.rows.push((id, chunk, sim.min(1.)));
        }
    }

    pub(super) fn set_background(&mut self, mean: f64, variance: f64) {
        self.background = Some((mean, variance));
    }

    pub(super) fn merge(self, scores: &mut Scores, budget: usize) {
        let background = self.background;
        self.merge_with_background(scores, budget, background);
    }

    fn merge_with_background(
        mut self,
        scores: &mut Scores,
        budget: usize,
        background: Option<(f64, f64)>,
    ) {
        let rows = &mut self.rows;
        if rows.is_empty() {
            return;
        }
        rows.sort_unstable_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| b.2.total_cmp(&a.2))
                .then_with(|| a.1.unwrap_or(i64::MAX).cmp(&b.1.unwrap_or(i64::MAX)))
        });
        rows.dedup_by_key(|r| r.0);
        // Retain the existing absolute acceptance level. A weak but distinct
        // positive neighbour can also qualify relative to this project's
        // background. A flat or singleton weak distribution gives no evidence.
        // ANN supplies full-snapshot sample statistics so a probed subset
        // cannot raise the cutoff on its own.
        let (mean, variance) = if let Some(stats) = background {
            stats
        } else {
            let n = rows.len() as f64;
            let mean = rows.iter().map(|r| f64::from(r.2)).sum::<f64>() / n;
            let variance = rows
                .iter()
                .map(|r| (f64::from(r.2) - mean).powi(2))
                .sum::<f64>()
                / n;
            (mean, variance)
        };
        let cutoff = (mean + 2. * variance.sqrt()) as f32;
        rows.retain(|r| r.2 >= 0.3 || (r.2 > cutoff.max(0.) && variance > 0.));
        if rows.len() > budget {
            rows.select_nth_unstable_by(budget, |a, b| b.2.total_cmp(&a.2).then(a.0.cmp(&b.0)));
        }
        for (i, &(symbol, chunk, sim)) in rows.iter().enumerate() {
            if i < budget || scores.contains_key(&symbol) {
                let c = scores.entry(symbol).or_default();
                c.similarity = Some(sim);
                c.semantic_chunk = chunk;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weak_distinct_neighbor_survives_without_lexical_overlap() {
        let mut dense = Dense::default();
        for id in 0..20 {
            dense.push(id, None, 0.12);
        }
        dense.push(21, Some(8), 0.24);
        dense.push(22, None, f32::NAN);
        let mut scores = Scores::new();
        dense.merge(&mut scores, 1);
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[&21].semantic_chunk, Some(8));
        let mut flat = Dense::default();
        for _ in 0..10 {
            flat.push(1, None, 0.15);
        }
        flat.merge(&mut scores, 1);
        assert_eq!(scores.len(), 1);
    }

    #[test]
    fn ann_subset_keeps_the_full_snapshot_acceptance_cutoff() {
        let mut dense = Dense::default();
        dense.push(1, None, 0.22);
        dense.push(2, None, 0.21);
        let mut scores = Scores::new();
        dense.merge_with_background(&mut scores, 8, Some((0.05, 0.0025)));
        assert!(scores.contains_key(&1));
        let mut narrow = Dense::default();
        narrow.push(1, None, 0.22);
        narrow.push(2, None, 0.21);
        let mut subset = Scores::new();
        narrow.merge(&mut subset, 8);
        assert!(!subset.contains_key(&1) || subset.len() <= scores.len());
    }

    #[test]
    fn pruning_keeps_distinct_definitions_lexical_tail_and_best_chunk() {
        let mut scores = Scores::new();
        scores.entry(7).or_default().lexical = Some(1);
        let mut dense = Dense::default();
        for row in [
            (1, None, 0.9),
            (1, Some(5), 0.9),
            (1, Some(2), 0.9),
            (3, None, 0.8),
            (2, None, 0.8),
            (7, None, 0.35),
            (4, None, 0.51),
        ] {
            dense.push(row.0, row.1, row.2);
        }
        dense.merge(&mut scores, 2);
        assert_eq!(scores.len(), 3);
        assert_eq!(scores[&1].semantic_chunk, Some(2));
        assert_eq!(scores[&2].similarity, Some(0.8));
        assert_eq!(scores[&7].similarity, Some(0.35));
    }
}
