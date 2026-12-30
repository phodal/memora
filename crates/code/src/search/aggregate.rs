//! Promote corroborated files into the ranked window before page truncation.
//! Exact symbols stay pinned. A file whose best definition sits just outside
//! the returned page can still enter when independent evidence supports it.
use super::Scores;
use std::collections::{HashMap, HashSet};

fn protected(candidate: &super::Candidate, limit: usize) -> bool {
    candidate.exact
        || candidate.named
        || candidate.lexical.is_some_and(|rank| rank < limit)
        || candidate.passage.is_some_and(|rank| rank < limit)
        || candidate.anchor_rank.is_some_and(|rank| rank < limit)
        || candidate.identifier_score > 0.
}

fn file_scores(ranked: &[(f32, i64)], scores: &Scores, width: usize) -> HashMap<i64, f32> {
    let mut files = HashMap::<i64, (f32, u32)>::new();
    for &(_, id) in ranked.iter().take(width) {
        let Some(file) = scores.get(&id).and_then(|c| c.file) else {
            continue;
        };
        let entry = files.entry(file).or_insert((0., 0));
        entry.0 = entry.0.max(scores[&id].score + scores[&id].link_score);
        entry.1 += 1;
    }
    files
        .into_iter()
        .map(|(file, (best, support))| (file, best + 0.12 * (1. + support as f32).ln()))
        .collect()
}

fn page_file_count(ranked: &[(f32, i64)], scores: &Scores, limit: usize, file: i64) -> usize {
    ranked
        .iter()
        .take(limit)
        .filter(|&&(_, id)| scores.get(&id).and_then(|c| c.file) == Some(file))
        .count()
}

/// Pull the best representative of a missing high-evidence file into the page.
/// Never displace a protected evidence hit or the only hit from its file.
pub(super) fn promote_before_cut(ranked: &mut [(f32, i64)], scores: &Scores, limit: usize) {
    if limit < 2 || ranked.len() <= limit {
        return;
    }
    let window = ranked.len().min(limit.saturating_mul(8).max(limit + 8));
    let files = file_scores(ranked, scores, window);
    if files.len() < 2 {
        return;
    }
    let mut present = HashSet::new();
    for &(_, id) in ranked.iter().take(limit) {
        if let Some(file) = scores.get(&id).and_then(|c| c.file) {
            present.insert(file);
        }
    }
    let mut missing = files
        .iter()
        .filter(|(file, _)| !present.contains(*file))
        .map(|(&file, &score)| (score, file))
        .collect::<Vec<_>>();
    missing.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    for (incoming, file) in missing.into_iter().take(limit.div_ceil(3).max(1)) {
        let Some(rep) = ranked[limit..window]
            .iter()
            .position(|&(_, id)| scores.get(&id).and_then(|c| c.file) == Some(file))
            .map(|offset| limit + offset)
        else {
            continue;
        };
        let Some(slot) = (1..limit).rev().find(|&i| {
            let id = ranked[i].1;
            scores.get(&id).is_some_and(|c| !protected(c, limit))
                && scores.get(&id).and_then(|c| c.file).is_some_and(|owned| {
                    present.contains(&owned)
                        && page_file_count(ranked, scores, limit, owned) > 1
                        && incoming + 1e-6 >= ranked[i].0
                })
        }) else {
            continue;
        };
        ranked.swap(slot, rep);
        present.insert(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scores_for(files: &[(i64, i64, f32, bool)]) -> (Vec<(f32, i64)>, Scores) {
        let mut scores = Scores::new();
        let mut ranked = Vec::new();
        for &(id, file, score, exact) in files {
            let candidate = scores.entry(id).or_default();
            candidate.file = Some(file);
            candidate.score = score;
            candidate.exact = exact;
            ranked.push((score, id));
        }
        ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        (ranked, scores)
    }

    #[test]
    fn missing_corroborated_file_enters_the_page_without_evicting_an_exact_hit() {
        let (mut ranked, scores) = scores_for(&[
            (1, 10, 9.0, true),
            (2, 11, 4.0, false),
            (3, 11, 3.8, false),
            (4, 12, 3.5, false),
            (5, 13, 3.4, false),
            (6, 14, 3.3, false),
            (7, 15, 3.9, false),
        ]);
        promote_before_cut(&mut ranked, &scores, 5);
        assert_eq!(ranked[0].1, 1);
        let page: HashSet<_> = ranked
            .iter()
            .take(5)
            .filter_map(|&(_, id)| scores[&id].file)
            .collect();
        assert!(page.contains(&15), "{ranked:?}");
        assert!(ranked.iter().any(|&(_, id)| id == 1));
    }

    #[test]
    fn exact_first_hit_is_never_moved() {
        let (mut ranked, scores) = scores_for(&[
            (1, 10, 8.0, true),
            (2, 11, 2.0, false),
            (3, 12, 1.9, false),
            (4, 13, 1.8, false),
        ]);
        let before = ranked[0];
        promote_before_cut(&mut ranked, &scores, 3);
        assert_eq!(ranked[0], before);
    }

    #[test]
    fn promotion_does_not_evict_the_only_hit_from_its_file() {
        let (mut ranked, scores) = scores_for(&[
            (1, 10, 5.0, false),
            (2, 11, 4.0, false),
            (3, 12, 3.9, false),
            (4, 13, 3.8, false),
            (5, 11, 3.5, false),
            (6, 14, 3.6, false),
        ]);
        promote_before_cut(&mut ranked, &scores, 5);
        let page: HashSet<_> = ranked
            .iter()
            .take(5)
            .filter_map(|&(_, id)| scores[&id].file)
            .collect();
        assert!(page.contains(&10), "{ranked:?}");
        assert!(page.contains(&12), "{ranked:?}");
        assert!(page.contains(&13), "{ranked:?}");
        assert!(page.contains(&14), "{ranked:?}");
    }

    #[test]
    fn promotion_does_not_evict_a_strong_lexical_or_passage_hit() {
        let (mut ranked, mut scores) = scores_for(&[
            (1, 10, 8.0, false),
            (2, 10, 7.9, false),
            (3, 11, 7.8, false),
            (4, 12, 7.7, false),
            (5, 13, 7.6, false),
            (6, 14, 7.5, false),
        ]);
        scores.get_mut(&2).unwrap().lexical = Some(1);
        scores.get_mut(&3).unwrap().passage = Some(1);
        promote_before_cut(&mut ranked, &scores, 4);
        let page: HashSet<_> = ranked
            .iter()
            .take(4)
            .filter_map(|&(_, id)| scores[&id].file)
            .collect();
        assert!(page.contains(&10), "{ranked:?}");
        assert!(page.contains(&11), "{ranked:?}");
    }
}
