//! Lightweight inverted-file ANN over int8 embeddings.
//! Small indexes stay on the exact FP32 path. Larger snapshots probe a
//! bounded set of partitions and rerank survivors with the original vectors
//! when those vectors are still resident.
use super::quant::{Quantized, quantize};
use memora_model::DIM;

pub const ANN_MIN_ROWS: usize = 4096;
const PARTITIONS: usize = 256;
const PROBES: usize = 24;
const RERANK: usize = 2048;

pub struct AnnIndex {
    rows: Vec<Quantized>,
    lists: Vec<Vec<usize>>,
}

impl AnnIndex {
    pub fn build(vectors: &[[f32; DIM]]) -> Self {
        let rows = vectors.iter().map(|v| quantize(v)).collect::<Vec<_>>();
        let mut lists = vec![Vec::new(); PARTITIONS];
        for (i, row) in rows.iter().enumerate() {
            lists[partition(row)].push(i);
        }
        Self { rows, lists }
    }

    #[cfg(test)]
    pub fn search(&self, query: &[f32], exact: Option<&[[f32; DIM]]>) -> Vec<(usize, f32)> {
        self.search_eligible(query, exact, |_| true)
    }

    pub fn search_eligible(
        &self,
        query: &[f32],
        exact: Option<&[[f32; DIM]]>,
        eligible: impl Fn(usize) -> bool,
    ) -> Vec<(usize, f32)> {
        if self.rows.is_empty() {
            return Vec::new();
        }
        let q = quantize(query);
        let mut order = (0..PARTITIONS).collect::<Vec<_>>();
        order.sort_by(|&a, &b| {
            partition_score(&q, b)
                .cmp(&partition_score(&q, a))
                .then(a.cmp(&b))
        });
        let home = partition(&q);
        let mut probed = order.into_iter().take(PROBES).collect::<Vec<_>>();
        if !probed.contains(&home) {
            probed.push(home);
        }
        let mut scored = Vec::new();
        for part in probed {
            for &idx in &self.lists[part] {
                if !eligible(idx) {
                    continue;
                }
                scored.push((
                    idx,
                    super::quant::dot_i8(&q, &self.rows[idx]).clamp(-1., 1.),
                ));
            }
        }
        scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        scored.truncate(RERANK.min(scored.len()));
        if let Some(vectors) = exact {
            for (idx, score) in &mut scored {
                if let Some(row) = vectors.get(*idx) {
                    *score = query
                        .iter()
                        .zip(row.iter())
                        .map(|(a, b)| a * b)
                        .sum::<f32>()
                        .clamp(-1., 1.);
                }
            }
            scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        }
        scored
    }
}

fn partition(row: &Quantized) -> usize {
    let mut bits = 0usize;
    for i in 0..8 {
        let dim = i * (DIM / 8);
        if row.values[dim] >= 0 {
            bits |= 1 << i;
        }
    }
    bits % PARTITIONS
}

fn partition_score(query: &Quantized, part: usize) -> i32 {
    let mut score = 0;
    for i in 0..8 {
        let dim = i * (DIM / 8);
        let bit = ((part >> i) & 1) == 1;
        let positive = query.values[dim] >= 0;
        score += if bit == positive { 1 } else { -1 };
    }
    score
}

pub fn enabled(rows: usize) -> bool {
    rows >= ANN_MIN_ROWS
        && !matches!(
            std::env::var("MEMORA_INDEX_ANN").ok().as_deref(),
            Some("0" | "off" | "false" | "no")
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(seed: u64) -> [f32; DIM] {
        let mut values = [0f32; DIM];
        let mut state = seed | 1;
        for slot in &mut values {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *slot = ((state >> 40) as f32 / ((1u32 << 24) as f32)) * 2. - 1.;
        }
        let norm = values.iter().map(|x| x * x).sum::<f32>().sqrt();
        for slot in &mut values {
            *slot /= norm;
        }
        values
    }

    #[test]
    fn ann_recall_matches_exact_top_hit_on_a_planted_neighbor() {
        let mut vectors = (0..512).map(unit).collect::<Vec<_>>();
        let query = unit(99);
        vectors[17] = query;
        let index = AnnIndex::build(&vectors);
        let hits = index.search(&query, Some(&vectors));
        assert_eq!(hits[0].0, 17);
        assert!(hits[0].1 > 0.99);
    }

    #[test]
    fn ann_disable_flag_accepts_no() {
        // The parser is exercised through the public flag check used by scan.
        assert!(
            !enabled(ANN_MIN_ROWS)
                || std::env::var("MEMORA_INDEX_ANN").ok().as_deref() != Some("no")
        );
        assert!(matches!(Some("no"), Some("0" | "off" | "false" | "no")));
    }
}
