use super::*;
impl Plan {
    // Structural chunks form a disjoint partition. Charge the BPE cost of
    // each line only once, sharing a range header across adjacent chunks.
    pub(super) fn select_blocks(
        &self,
        blocks: &mut Vec<Block>,
        boundaries: &mut Vec<usize>,
        mmr: bool,
    ) -> Vec<(usize, usize)> {
        let mut order = vec![];
        let mut covered = HashSet::new();
        let mut files = HashSet::new();
        let mut terms = HashSet::<usize>::new();
        // Compare actual source tokens, independently of path or role.
        // Build signatures only for the bounded shortlist, never for the tree.
        let mut signatures = if mmr {
            blocks
                .iter()
                .map(|b| {
                    let e = &b.evidence;
                    self.files[e.file].lines[e.start - 1..e.end]
                        .iter()
                        .flat_map(|s| s.split(|c: char| !c.is_alphanumeric() && c != '_'))
                        .filter(|s| !s.is_empty())
                        .collect::<HashSet<_>>()
                })
                .collect::<Vec<_>>()
        } else {
            vec![]
        };
        let mut redundant = vec![0f32; blocks.len()];
        while !blocks.is_empty() && order.len() < 4096 {
            let gain = |i: usize, b: &Block| {
                let e = &b.evidence;
                if !mmr {
                    return e.score;
                }
                let novel = b.counts.iter().filter(|(i, _)| !terms.contains(i)).count() as f32
                    / b.counts.len().max(1) as f32;
                let adjacent = covered.contains(&(e.file, e.start - 1))
                    || covered.contains(&(e.file, e.end + 1));
                let overhead = if adjacent {
                    0
                } else {
                    50 + self.files[e.file].path.len() / 3
                };
                (e.score * (1. + novel) - redundant[i]) / ((e.cost + overhead + 32) as f32).sqrt()
            };
            let (i, value) = blocks
                .iter()
                .enumerate()
                .map(|(i, b)| (i, gain(i, b)))
                .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
                .unwrap();
            if value <= 0. {
                break;
            }
            let best = blocks.remove(i);
            let e = best.evidence;
            let signature = mmr.then(|| signatures.remove(i));
            redundant.remove(i);
            if files.len() >= self.limit && !files.contains(&e.file) {
                continue;
            }
            files.insert(e.file);
            if let Some(signature) = signature {
                for (other, penalty) in signatures.iter().zip(&mut redundant) {
                    let common = signature.intersection(other).count();
                    let union = signature.len() + other.len() - common;
                    if union > 0 {
                        let similarity = common as f32 / union as f32;
                        *penalty = penalty.max(e.score * similarity.powi(2) / 2.);
                    }
                }
            }
            terms.extend(best.counts.iter().map(|(i, _)| *i));
            for n in e.start..=e.end {
                if covered.insert((e.file, n)) {
                    order.push((e.file, n));
                }
            }
            boundaries.push(order.len());
        }
        order
    }

    #[cfg(feature = "local-model")]
    pub(super) fn rerank_blocks(
        &self,
        q: &str,
        blocks: &mut [Block],
        model: &dyn memora_model::Rerank,
    ) {
        let n = blocks.len().min(12);
        if n < 2 || q.len() > 1024 || memora_storage::sensitive(q) {
            return;
        }
        let docs = blocks[..n]
            .iter()
            .map(|b| {
                let e = &b.evidence;
                let f = &self.files[e.file];
                format!("{}\n{}", f.path, f.lines[e.start - 1..e.end].join("\n"))
            })
            .collect::<Vec<_>>();
        if docs
            .iter()
            .any(|d| d.len() > 4096 || memora_storage::sensitive(d))
        {
            return;
        }
        let Ok(scores) = model.rerank(q, &docs) else {
            return;
        };
        if scores.len() != n || scores.iter().any(|s| !s.is_finite()) {
            return;
        }
        let mut order = (0..n).collect::<Vec<_>>();
        order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
        if scores[order[0]] == scores[order[n - 1]] {
            return;
        }
        let peak = blocks[0].evidence.score;
        for (rank, i) in order.into_iter().enumerate() {
            blocks[i].evidence.score += peak / (1. + rank as f32).sqrt();
        }
    }
}
