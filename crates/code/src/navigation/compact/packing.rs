//! Fill residual space after the ranked prefix with whole evidence blocks.
//! Quantized weights bound the DP even for large byte limits. Exact wire
//! validation by the caller covers BPE boundaries and range merging.
use super::*;
use std::ops::Range;

const CAP: usize = 256;
const LOOKAHEAD: usize = 32;

fn choose(items: &[(usize, usize)]) -> u32 {
    let mut best = [(0, 0); CAP + 1];
    for (i, &(cost, gain)) in items.iter().take(LOOKAHEAD).enumerate() {
        for room in (cost..=CAP).rev() {
            let (value, mask) = best[room - cost];
            if value + gain > best[room].0 {
                best[room] = (value + gain, mask | (1 << i));
            }
        }
    }
    best[CAP].1
}

fn scaled_cost(cost: usize, free: usize) -> usize {
    if cost > free {
        CAP + 1
    } else if cost == 0 {
        0
    } else {
        (cost * CAP).div_ceil(free)
    }
}

impl Plan {
    pub(super) fn additions(
        &self,
        order: &[(usize, usize)],
        boundaries: &[usize],
        kept: Range<usize>,
        (bytes, tokens): (usize, Option<usize>),
        includes_source: bool,
        mut charge: impl FnMut(Compact) -> Result<(usize, usize)>,
    ) -> Result<Vec<Range<usize>>> {
        if kept.end == order.len() {
            return Ok(vec![]);
        }
        let covered: HashSet<_> = order[kept.clone()].iter().copied().collect();
        let mut start = kept.end;
        let mut choices = Vec::new();
        let mut weights = Vec::new();
        for &end in boundaries.iter().filter(|&&n| n > kept.end).take(LOOKAHEAD) {
            let block = start..end;
            start = end;
            // Only the connected ranges touching this block can change.
            // A bridge can remove a header even when neither resource has
            // any space left. Never invent coordinates between ranges.
            let coords = &order[block.clone()];
            let mut touching = BTreeSet::new();
            let mut useful = 0;
            let mut raw_bytes = 0;
            for &(file, line) in coords {
                let text = &self.files[file].lines[line - 1];
                raw_bytes += text.len();
                useful += usize::from(!text.trim().is_empty());
                for step in [-1isize, 1] {
                    let mut n = line;
                    while let Some(next) = n.checked_add_signed(step) {
                        if !covered.contains(&(file, next)) || !touching.insert((file, next)) {
                            break;
                        }
                        n = next;
                    }
                }
            }
            // A disconnected record cannot save any existing headers.
            if touching.is_empty() && ((includes_source && raw_bytes > bytes) || tokens == Some(0))
            {
                continue;
            }
            let mut affected = touching.into_iter().collect::<Vec<_>>();
            let before = if affected.is_empty() {
                (0, 0)
            } else {
                charge(self.render(&affected)?)?
            };
            affected.extend_from_slice(coords);
            let after = charge(self.render(&affected)?)?;
            let mut weight = scaled_cost(after.0.saturating_sub(before.0), bytes);
            if let Some(limit) = tokens {
                weight = weight.max(scaled_cost(after.1.saturating_sub(before.1), limit));
            }
            let gain = (LOOKAHEAD - weights.len()) * (1 + useful.min(6));
            weights.push((weight, gain));
            choices.push(block);
        }
        let mask = choose(&weights);
        Ok(choices
            .into_iter()
            .enumerate()
            .filter_map(|(i, r)| (mask & (1 << i) != 0).then_some(r))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn knapsack_prefers_two_complete_blocks_and_never_reuses_one() {
        assert_eq!(choose(&[(210, 10), (128, 7), (128, 6), (257, 99)]), 6);
        assert_eq!(choose(&[(256, 4), (256, 4)]), 1);
        assert_eq!(choose(&[(257, 9)]), 0);
    }
}
