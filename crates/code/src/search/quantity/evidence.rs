//! Resolve a verified numeric match to one file and one line on the compact page.
use super::Quantity;
use crate::search::{
    CodeIndex, Hit, Location, Query, Results, Verified, context::TARGET_FILES,
    context_concepts::code_terms, context_files::first_in_files, literal, location, query_terms,
    stem, terms, verified_source,
};
use anyhow::Result;
use rusqlite::params;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

enum Candidate {
    Passage(Location, usize),
    Import { path: String, name: String },
}

impl Candidate {
    fn path(&self) -> &str {
        match self {
            Self::Passage(loc, _) => &loc.path,
            Self::Import { path, .. } => path,
        }
    }

    fn confirm(self, quantity: Quantity, source: &str) -> Option<Hit> {
        let source = super::source::executable(self.path(), source)?;
        match self {
            Self::Import { path, name } => {
                let line = quantity.declaration(&source, &name)?;
                Some(literal::line_hit(&path, &name, line, String::new()))
            }
            Self::Passage(loc, line) => {
                if line == 0
                    || !(loc.start..=loc.end).contains(&line)
                    || quantity.quality(source.lines().nth(line - 1)?).is_none()
                {
                    return None;
                }
                let mut hit = literal::location_hit(loc, String::new());
                hit.snippet_start = line;
                hit.snippet_end = line;
                Some(hit)
            }
        }
    }
}

impl CodeIndex<'_> {
    // A declaration inside a macro may have no passage. Only follow a
    // resolved import when two different files on the verified page share
    // one matching constant. Do not expand macros or infer a module path.
    fn shared_constant(
        &self,
        results: &Results,
        relevant: impl Fn(&str) -> bool,
    ) -> Result<Option<(String, String, String)>> {
        let page: Vec<_> = first_in_files(&results.hits)
            .take(TARGET_FILES)
            .filter_map(|(_, h)| {
                let path = &h.location.path;
                Some((path, results.checked.get(path)?.as_ref()?))
            })
            .collect();
        if page.len() < 2 {
            return Ok(None);
        }
        let mut stmt = self.db.prepare_cached(
            "SELECT t.path,t.digest,i.original FROM json_each(?2) j
             CROSS JOIN code_file f ON f.project=?1 AND f.path=json_extract(j.value,'$[0]')
                AND f.digest=json_extract(j.value,'$[1]')
             CROSS JOIN code_import i ON i.file=f.id
             CROSS JOIN code_file t ON t.id=i.target AND t.project=?1
             WHERE i.original GLOB '[A-Z]*' AND i.original NOT GLOB '*[^A-Z0-9_]*'
             GROUP BY t.id,i.original HAVING count(DISTINCT f.id)>=2 ORDER BY t.path,i.original",
        )?;
        let mut rows = stmt.query(params![self.project, serde_json::to_string(&page)?])?;
        let mut found = None;
        while let Some(row) = rows.next()? {
            let name: String = row.get(2)?;
            if relevant(&name) {
                if found.is_some() {
                    return Ok(None);
                }
                found = Some((row.get(0)?, row.get(1)?, name));
            }
        }
        Ok(found)
    }

    // A quantity may be absent from all the lexical function views. Let
    // one independently corroborated passage compete for one file slot.
    pub(in crate::search) fn numeric_evidence(
        &self,
        query: &Query<'_>,
        quantity: Quantity,
        prompt: &str,
        concepts: &[Vec<String>],
        results: &mut Results,
        verified: &mut Verified,
    ) -> Result<Option<(String, usize)>> {
        let normalized = terms(prompt);
        let words: HashSet<_> = query_terms(&normalized)
            .filter(|w| w.bytes().all(|b| b.is_ascii_alphabetic()))
            .map(stem)
            .collect();
        if words.is_empty() {
            return Ok(None);
        }
        // An unsplit file stem can identify which of several identical
        // limits matters. Only join adjacent, unambiguous query concepts.
        let joined: HashMap<_, _> = concepts
            .windows(2)
            .filter_map(|pair| {
                let ([a], [b]) = (pair[0].as_slice(), pair[1].as_slice()) else {
                    return None;
                };
                Some((
                    format!("{a}{b}"),
                    [*words.get(stem(a))?, *words.get(stem(b))?],
                ))
            })
            .collect();
        let overlap = |text: &str| {
            let normalized = code_terms(text);
            normalized
                .split_whitespace()
                .map(stem)
                .filter_map(|w| words.get(w).copied())
                .collect::<HashSet<_>>()
        };
        let eligible = |path: &str, name: &str| {
            !query.excludes(path)
                && !query.excluded_name(name)
                && !query.source.deprioritize(path)
                && !crate::navigation::test_file(path)
                && !memora_storage::sensitive(path)
                && !memora_storage::sensitive(name)
        };
        let mut candidates = Vec::new();
        if !results.quantity_chunks.is_empty() {
            // Reuse the bounded shortlist from the original question. Do
            // not repeat MATCH after translation or scan the whole project.
            let mut stmt = self.db.prepare_cached(
                "SELECT f.path,s.qualified,s.kind,s.first_line,s.last_line,f.digest,c.first_line,c.body,j.key
                 FROM json_each(?2) j CROSS JOIN code_chunk c ON c.id=j.value
                 CROSS JOIN code_symbol s ON s.id=c.symbol CROSS JOIN code_file f ON f.id=s.file
                 WHERE f.project=?1 AND s.is_test=0 AND s.kind IN ('function','constant','type')
                 ORDER BY j.key",
            )?;
            let ids: Vec<_> = results.quantity_chunks.iter().map(|p| p.id).collect();
            let mut rows = stmt.query(params![self.project, serde_json::to_string(&ids)?])?;
            while let Some(row) = rows.next()? {
                let loc = location(row)?;
                let hash: String = row.get(5)?;
                let start = row.get::<_, u32>(6)? as usize;
                let body = row.get_ref(7)?.as_str()?;
                let passage = &results.quantity_chunks[row.get::<_, u32>(8)? as usize];
                let Some((local, exact, offset)) = passage
                    .lines
                    .iter()
                    .filter_map(|(i, l)| {
                        let exact = quantity.quality(l)?;
                        Some((overlap(l).len(), exact, std::cmp::Reverse(*i)))
                    })
                    .max()
                else {
                    continue;
                };
                if !eligible(&loc.path, &loc.name) {
                    continue;
                }
                let mut support = overlap(body);
                support.extend(overlap(&loc.name));
                if support.len() < 2 && local == 0 {
                    continue;
                }
                // Disambiguate repeated limits with *distinct* words from
                // the surrounding passage and file. A path alone cannot
                // nominate a number, or count a name a second time.
                let path = Path::new(&loc.path).with_extension("");
                support.extend(overlap(&path.to_string_lossy()));
                if let Some(file) = path.file_name().and_then(|f| f.to_str())
                    && let Some(pair) = joined.get(&file.to_ascii_lowercase())
                {
                    support.extend(pair);
                }
                let support = support.len();
                candidates.push((
                    (support + local, support, exact),
                    Candidate::Passage(loc, start + offset.0),
                    hash,
                ));
            }
        }
        if candidates.is_empty()
            && let Some((path, hash, name)) =
                self.shared_constant(results, |name| overlap(name).len() >= 2)?
            && eligible(&path, &name)
        {
            candidates.push(((0, 0, false), Candidate::Import { path, name }, hash));
        }
        // Prefer terms on the comparison itself. Recheck the winning line
        // in admissible, redacted working-tree source before moving a file.
        candidates.sort_by_key(|c| std::cmp::Reverse(c.0));
        candidates.truncate(TARGET_FILES * 2);
        let root = Path::new(self.project);
        verified
            .allowed
            .prime(candidates.iter().map(|c| c.1.path()))?;
        for (_, candidate, hash) in candidates {
            let path = candidate.path();
            if results
                .checked
                .get(path)
                .is_some_and(|h| h.as_ref() != Some(&hash))
            {
                continue;
            }
            let Some(src) = verified_source(verified, root, path, hash.clone())? else {
                continue;
            };
            if !crate::navigation::admissible(path, &src) {
                continue;
            }
            let source = crate::navigation::redact_source(&src);
            let Some(hit) = candidate.confirm(quantity, &source) else {
                continue;
            };
            let path = &hit.location.path;
            results.checked.insert(path.clone(), Some(hash));
            results.hits.retain(|h| h.location.path != *path);
            let winner = (path.clone(), hit.snippet_start);
            results.hits.insert(0, hit);
            return Ok(Some(winner));
        }
        Ok(None)
    }
}
