//! Estimate coverage from the existing clause vectors. A match in one
//! clause is never evidence for a different action in the same clause.

#[derive(Default)]
pub(super) struct Clause {
    covered: bool,
    plausible: bool,
    // Keep competitors even when their own evidence is weak.
    combined: Vec<f32>,
    supported: Option<usize>,
}

impl Clause {
    pub(super) fn observe(
        &mut self,
        [trigger, combined, summary]: [f32; 3],
        hit: bool,
        context: Option<[f32; 2]>,
    ) {
        self.covered |= hit;
        // A near miss deserves an independent lookup. Do not infer
        // absence from a failed rerank or just from the number of hits.
        self.plausible |= hit || trigger >= 0.50 || combined.max(summary) >= 0.45;
        let consensus = trigger.min(combined).min(summary) >= 0.55;
        let contextual = context.is_some_and(|[frame, purpose]| {
            combined >= 0.50
                && summary >= 0.45
                && trigger >= 0.30
                && frame.min(purpose) >= 0.50
                && combined.max(frame.min(purpose)) >= 0.55
        });
        if (consensus || contextual) && self.combined.iter().all(|&v| v < combined) {
            self.supported = Some(self.combined.len());
        }
        self.combined.push(combined);
    }

    fn winner(&self) -> Option<usize> {
        let i = self.supported?;
        self.combined
            .iter()
            .enumerate()
            .all(|(j, v)| i == j || self.combined[i] - v >= 0.10)
            .then_some(i)
    }
}

// Require a clear change of subject: this rule must beat its nearest
// rival and be a better fit here than in another independently matched
// clause. All comparisons use the original matrix to prevent chaining.
pub(super) fn promotions(clauses: &[Clause]) -> impl Iterator<Item = (usize, usize)> {
    clauses.iter().enumerate().filter_map(|(index, c)| {
        if c.covered {
            return None;
        }
        let i = c.winner()?;
        clauses
            .iter()
            .any(|other| {
                (other.covered || other.winner().is_some_and(|j| j != i))
                    && c.combined[i] - other.combined[i] >= 0.10
            })
            .then_some((index, i))
    })
}

// Require two actual action vectors and a trailing distributive question.
// Never treat a capped list of clauses as exhaustive.
pub(super) fn checked_pair(task: &str, clauses: &[Clause]) -> bool {
    let [a, b, question] = clauses else {
        return false;
    };
    !question.covered
        && super::queries::explicit_pair(task)
        && ((a.covered && !b.plausible) || (b.covered && !a.plausible))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clause(a: f32, b: f32, hit: bool) -> Clause {
        let mut c = Clause::default();
        c.observe([a; 3], hit, None);
        c.observe([b; 3], false, None);
        c
    }

    #[test]
    fn distinct_actions_can_cover_each_other_but_repetition_cannot() {
        let repeated = [clause(0.56, 0.31, false), clause(0.58, 0.32, false)];
        assert!(promotions(&repeated).next().is_none());
        let distinct = [clause(0.56, 0.31, false), clause(0.31, 0.58, false)];
        assert_eq!(promotions(&distinct).collect::<Vec<_>>(), [(0, 0), (1, 1)]);
    }

    #[test]
    fn require_independent_support_and_a_margin_over_both_rivals() {
        for c in [
            clause(0.51, 0.58, false),
            clause(0.3, 0.51, false),
            clause(0.31, 0.58, true),
        ] {
            assert!(promotions(&[clause(0.75, 0.35, true), c]).next().is_none());
        }
        let close = [clause(0.75, 0.52, true), clause(0.31, 0.58, false)];
        assert!(promotions(&close).next().is_none());
        let mut c = Clause::default();
        c.observe([0.3; 3], false, None);
        c.observe([0.43, 0.58, 0.54], false, Some([0.52, 0.56]));
        assert_eq!(
            promotions(&[clause(0.75, 0.34, true), c]).collect::<Vec<_>>(),
            [(1, 1)]
        );
    }

    #[test]
    fn split_miss_needs_a_clear_gap_and_an_independent_hit() {
        let q = "升级系统，整理文档，分别有什么要求？";
        let hit = || clause(0.72, 0.2, true);
        let miss = || clause(0.32, 0.33, false);
        assert!(checked_pair(q, &[hit(), miss(), miss()]));
        assert!(checked_pair(q, &[miss(), hit(), miss()]));
        assert!(!checked_pair(q, &[hit(), clause(0.46, 0.3, false), miss()]));
        assert!(!checked_pair(q, &[hit(), hit(), miss()]));
        assert!(!checked_pair(q, &[miss(), miss(), miss()]));
        assert!(!checked_pair(q, &[hit(), miss(), miss(), miss()]));
    }
}
