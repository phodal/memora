//! Resolve forwarding within verified sources only. The graph's symbol ID
//! wins over spelling, including when the resolved destination isn't visible.
use super::{
    candidates::{Facts, Seed},
    *,
};

const CALLS: &str = "
SELECT s.id,s.qualified,s.first_line,s.last_line,c.line,c.name,c.target,c.confidence,c.resolution,
       t.qualified,tf.path,tf.digest,t.first_line,t.last_line,c.receiver,c.col
FROM code_file f JOIN code_symbol s ON s.file=f.id
JOIN code_call c ON c.caller=s.id
LEFT JOIN code_symbol t ON t.id=c.target AND t.is_test=0
LEFT JOIN code_file tf ON tf.id=t.file AND tf.project=f.project
WHERE f.project=?1 AND f.path=?2 AND f.digest=?3
AND c.forwarded IS NULL AND c.declared IS NULL
ORDER BY s.id,c.line,c.col LIMIT 8192";

// Drive the join from one verified file. Starting with relation kind scans
// every field access in the index for each file in the plan.
const FIELDS: &str = "
SELECT s.id,s.qualified,s.first_line,s.last_line,r.name,r.line,r.kind,r.target,r.confidence, EXISTS (SELECT 1 FROM code_call c WHERE c.caller=s.id AND c.line=r.line AND c.name=r.name)
FROM code_file f CROSS JOIN code_symbol s ON s.file=f.id
CROSS JOIN code_rel r ON r.src=s.id AND r.kind IN ('READS_FIELD','WRITES_FIELD')
WHERE f.project=?1 AND f.path=?2 AND f.digest=?3 AND s.is_test=0
ORDER BY s.id,r.line,r.name LIMIT 8192";

fn split(s: &str) -> (&str, &str) {
    s.rsplit_once("::").unwrap_or(("", s))
}

struct Site {
    file: usize,
    line: usize,
    scope: usize,
    caller: i64,
    confidence: f32,
    support: [f32; 2],
}

impl Plan {
    pub(super) fn forwarding(
        &mut self,
        index: &CodeIndex<'_>,
        seeds: &[Seed],
        q: &str,
        layouts: &Layouts,
    ) -> Result<()> {
        let mut hits = HashMap::<(usize, &str), Vec<&Seed>>::new();
        let mut files = BTreeSet::new();
        for seed in seeds.iter().filter(|s| s.origin == Origin::Search) {
            hits.entry((seed.file, &seed.symbol))
                .or_default()
                .push(seed);
            files.insert(seed.file);
        }
        if files.is_empty() {
            return Ok(());
        }
        // Calibrate each hit from its own verified definition excerpts.
        // Alternative windows into that definition cast a single vote.
        let mut excerpts = HashMap::<(usize, &str), Vec<&Evidence>>::new();
        for e in self.items.iter().filter(|e| e.origin == Origin::Search) {
            excerpts.entry((e.file, &e.symbol)).or_default().push(e);
        }
        let direct = |file, name: &str, start: usize, end: usize| {
            hits.get(&(file, name))
                .into_iter()
                .flatten()
                .filter(|s| s.start >= start && s.end <= end)
                .map(|s| s.score)
                .fold(0., f32::max)
        };
        let support = |file, name: &str, start: usize, end: usize| {
            excerpts
                .get(&(file, name))
                .into_iter()
                .flatten()
                .filter(|e| e.start >= start && e.end <= end)
                .map(|e| e.score)
                .fold(direct(file, name, start, end), f32::max)
        };
        let prose = crate::search::affirmative_prose(q);
        let explicit: HashSet<_> = prose
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|w| !w.is_empty())
            .collect();
        let mentioned = |name: &str| explicit.contains(name.to_ascii_lowercase().as_str());
        let paths = self
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| ((f.path.as_str(), f.hash.as_str()), i))
            .collect::<HashMap<_, _>>();
        let mut facts = Facts::default();
        let mut calls = index.db.prepare_cached(CALLS)?;
        let mut fields = index.db.prepare_cached(FIELDS)?;
        let mut edges = HashMap::<i64, Vec<Site>>::new();
        let mut receivers = HashSet::new();
        let mut incoming = HashMap::<i64, f32>::new();
        let mut targets = files.clone();
        let weight = |file: usize, name: &str| {
            hits.get(&(file, name))
                .into_iter()
                .flatten()
                .map(|s| s.score)
                .fold(0., f32::max)
        };
        let mut lookup = index.db.prepare_cached(
            "
            SELECT s.id,f.path,f.digest,t.name
            FROM code_file src
            LEFT JOIN code_import i ON i.file=src.id AND i.local=?1
            JOIN code_file f ON f.project=src.project
              AND f.id=CASE WHEN i.file IS NULL THEN src.id ELSE i.target END
            JOIN code_symbol t ON t.file=f.id AND t.kind='type'
              AND t.name=coalesce(i.original,?1)
            JOIN code_symbol s ON s.file=f.id AND s.kind='function' AND s.is_test=0
              AND s.name=?2 AND s.qualified=t.qualified||'::'||?2
            WHERE src.project=?3 AND src.path=?4 AND src.digest=?5
              AND (SELECT count(*) FROM code_import WHERE file=src.id AND local=?1)<=1
            LIMIT 2",
        )?;
        let mut tuple_calls = Vec::new();
        let mut evidence = HashMap::<i64, f32>::new();
        let mut receiver_fields = HashMap::<(i64, usize), f32>::new();
        let mut resolved_sites = HashMap::<i64, Vec<(usize, usize, usize, f32)>>::new();
        let normalized = crate::search::requested_terms(q);
        let requested = crate::search::query_terms(&normalized).collect::<HashSet<_>>();
        let mut readers = HashMap::<i64, (String, f32)>::new();
        let mut data = index.db.prepare_cached(
            "
            SELECT s.id,s.name,s.first_line,s.last_line,r.line,t.name,t.first_line,t.last_line,t.id,t.qualified,s.qualified
            FROM code_file f JOIN code_symbol s ON s.file=f.id
            LEFT JOIN code_rel r ON r.src=s.id AND r.kind='READS_FIELD'
            LEFT JOIN code_symbol t ON t.id=r.target AND t.file=s.file
            WHERE f.project=? AND f.path=? AND f.digest=? AND s.is_test=0 LIMIT 8192",
        )?;
        for &file in &files {
            let src = &self.files[file];
            let mut rows = data.query(params![self.project, src.path, src.hash])?;
            while let Some(row) = rows.next()? {
                let id = row.get::<_, i64>(0)?;
                let score = support(
                    file,
                    row.get_ref(1)?.as_str()?,
                    row.get::<_, u32>(2)? as usize,
                    row.get::<_, u32>(3)? as usize,
                );
                if score > 0. {
                    evidence.insert(id, score);
                }
                if let Some(name) = row.get_ref(5)?.as_str_or_null()? {
                    let owner = split(row.get_ref(9)?.as_str()?).0;
                    let reader = direct(
                        file,
                        row.get_ref(1)?.as_str()?,
                        row.get::<_, u32>(2)? as usize,
                        row.get::<_, u32>(3)? as usize,
                    );
                    if reader > 0.
                        && !owner.is_empty()
                        && split(row.get_ref(10)?.as_str()?).0 == owner
                    {
                        let best = readers
                            .entry(row.get(8)?)
                            .or_insert_with(|| (owner.to_owned(), 0f32));
                        best.1 = best.1.max(reader);
                    }
                    let score = direct(
                        file,
                        name,
                        row.get::<_, u32>(6)? as usize,
                        row.get::<_, u32>(7)? as usize,
                    );
                    if score > 0. {
                        let v = receiver_fields
                            .entry((id, row.get::<_, u32>(4)? as usize))
                            .or_default();
                        *v = v.max(score);
                    }
                }
            }
        }
        for file in files {
            let src = &self.files[file];
            let mut rows = calls.query(params![self.project, src.path, src.hash])?;
            while let Some(row) = rows.next()? {
                let id = row.get::<_, i64>(0)?;
                let (owner, name) = split(row.get_ref(1)?.as_str()?);
                let scope = row.get::<_, u32>(2)? as usize;
                let line = row.get::<_, u32>(4)? as usize;
                let callee = row.get_ref(5)?.as_str()?;
                let end = row.get::<_, u32>(3)? as usize;
                let a = direct(file, name, scope, end);
                let Some(target) = row.get::<_, Option<i64>>(6)? else {
                    if !owner.is_empty()
                        && (a > 0.
                            || weight(file, owner) > 0.
                            || name == callee && hits.keys().any(|&(f, n)| f != file && n == name))
                        && row.get_ref(14)?.as_str()? == "*"
                        && let Some(ty) = structural::tuple_receiver(
                            layouts,
                            src,
                            owner,
                            (line, row.get::<_, u32>(15)? as usize),
                        )
                    {
                        let mut found =
                            lookup.query(params![ty, callee, self.project, src.path, src.hash])?;
                        if let Some(t) = found.next()?
                            && let Some(&dest) =
                                paths.get(&(t.get_ref(1)?.as_str()?, t.get_ref(2)?.as_str()?))
                        {
                            let target = t.get::<_, i64>(0)?;
                            let ty = t.get::<_, String>(3)?;
                            if found.next()?.is_none() && target != id {
                                let class = weight(file, owner).hypot(weight(dest, &ty));
                                receivers.insert(target);
                                let b = evidence.get(&target).copied().unwrap_or_default();
                                if a > 0. || b > 0. && class > 0. {
                                    targets.insert(dest);
                                    tuple_calls.push((
                                        file,
                                        scope,
                                        line,
                                        id,
                                        callee.to_owned(),
                                        [a.max(weight(dest, &ty)), b.max(weight(file, owner))],
                                    ));
                                    edges.entry(target).or_default().push(Site {
                                        file,
                                        line,
                                        scope,
                                        caller: id,
                                        confidence: 1.,
                                        support: [support(file, name, scope, end), b.hypot(class)],
                                    });
                                }
                            }
                        }
                    }
                    continue;
                };
                if target == id || row.get_ref(10)?.as_str_or_null()?.is_none() {
                    continue;
                }
                let Some(&dest) =
                    paths.get(&(row.get_ref(10)?.as_str()?, row.get_ref(11)?.as_str()?))
                else {
                    continue;
                };
                let confidence = row.get::<_, Option<f32>>(7)?.unwrap_or_default();
                if crate::relation_provenance(
                    row.get_ref(8)?.as_str_or_null()?,
                    Some(confidence.into()),
                ) == crate::Provenance::Ambiguous
                {
                    continue;
                }
                let (other, method) = split(row.get_ref(9)?.as_str()?);
                let b = direct(
                    dest,
                    method,
                    row.get::<_, u32>(12)? as usize,
                    row.get::<_, u32>(13)? as usize,
                );
                resolved_sites
                    .entry(target)
                    .or_default()
                    .push((file, scope, line, confidence));
                if a > 0. {
                    let v = incoming.entry(target).or_default();
                    *v = v.max(a * confidence);
                }
                if file == dest && a > 0. && b > 0. && !owner.is_empty() {
                    let matches = |s: &str| {
                        crate::search::terms(s)
                            .split_whitespace()
                            .any(|w| explicit.contains(w))
                    };
                    if matches(owner) && matches(callee) {
                        facts.record(
                            scope,
                            Seed {
                                file,
                                start: line,
                                end: line,
                                role: Role::Call,
                                symbol: callee.into(),
                                score: 0.,
                                confidence,
                                origin: Origin::Companion,
                            },
                            [
                                support(file, name, scope, end),
                                *evidence.get(&target).unwrap_or(&b),
                            ],
                        );
                    }
                }
                if method != callee {
                    continue;
                }
                let owners = owner != other && mentioned(owner) && mentioned(other);
                // A forwarded setter must actually delegate that property.
                // A read accessor may instead be called by another method.
                if name == callee || a > 0. || b > 0. {
                    targets.insert(dest);
                    let support = if owners {
                        // Both type names can be hits even if neither method is.
                        [a.max(weight(file, owner)), b.max(weight(dest, other))]
                    } else {
                        [a, b]
                    };
                    edges.entry(target).or_default().push(Site {
                        file,
                        line,
                        scope,
                        caller: id,
                        confidence,
                        support,
                    });
                }
            }
        }
        let mut guards = HashMap::new();
        for (file, scope, line, id, method, pair) in tuple_calls {
            if let Some(sites) = resolved_sites.get(&id) {
                for &(i, caller, n, confidence) in sites {
                    if i != file {
                        continue;
                    }
                    let boundaries = guards
                        .entry(i)
                        .or_insert_with(|| structural::guard_ends(layouts, &self.files[i]));
                    let Some(&end) = boundaries.get(&n) else {
                        continue;
                    };
                    if end == n {
                        continue;
                    }
                    for (scope, start, end) in [(scope, line, line), (caller, n, end)] {
                        facts.record(
                            scope,
                            Seed {
                                file,
                                start,
                                end,
                                role: Role::Call,
                                symbol: method.clone(),
                                score: 0.,
                                confidence,
                                origin: Origin::Companion,
                            },
                            pair,
                        );
                    }
                }
            }
        }
        // Count distinct, verified writers per field. Multiple assignments
        // in one method contribute one vote. Share support across ambiguous
        // writers instead of inferring their purpose from a method name.
        let mut writers = std::collections::BTreeMap::<_, std::collections::BTreeMap<_, _>>::new();
        for file in targets {
            let src = &self.files[file];
            let mut rows = fields.query(params![self.project, src.path, src.hash])?;
            while let Some(row) = rows.next()? {
                let id = row.get::<_, i64>(0)?;
                let (_, method) = split(row.get_ref(1)?.as_str()?);
                let scope = row.get::<_, u32>(2)? as usize;
                let end = row.get::<_, u32>(3)? as usize;
                let field = row.get_ref(4)?.as_str()?;
                let line = row.get::<_, u32>(5)? as usize;
                let role = if row.get_ref(6)?.as_str()? == "WRITES_FIELD" {
                    Role::Write
                } else {
                    Role::Read
                };
                let field_hit = row
                    .get::<_, Option<i64>>(7)?
                    .and_then(|id| evidence.get(&id).copied())
                    .unwrap_or_default();
                // A direct field hit and a distinct reader of that exact field
                // can nominate its writer even when the setter is absent from
                // the lexical shortlist. Never join fields by spelling.
                if role == Role::Write
                    && field_hit > 0.
                    && !evidence.contains_key(&id)
                    && crate::search::terms(field)
                        .split_whitespace()
                        .any(|w| requested.contains(w))
                    && let Some(target) = row.get::<_, Option<i64>>(7)?
                    && let Some((owner, reader)) = readers.get(&target)
                    && split(row.get_ref(1)?.as_str()?).0 == owner
                    && !row.get::<_, bool>(9)?
                {
                    let writer = Seed {
                        file,
                        start: scope,
                        end,
                        role: Role::Definition,
                        symbol: method.into(),
                        score: 0.,
                        confidence: row.get::<_, Option<f32>>(8)?.unwrap_or_default(),
                        origin: Origin::Companion,
                    };
                    writers
                        .entry(target)
                        .or_default()
                        .entry(id)
                        .or_insert((writer, [field_hit, *reader]));
                }
                if row.get::<_, bool>(9)? && field_hit > 0. {
                    facts.record(
                        scope,
                        Seed {
                            file,
                            start: line,
                            end: line,
                            role,
                            symbol: field.into(),
                            score: 0.,
                            confidence: row.get::<_, Option<f32>>(8)?.unwrap_or_default(),
                            origin: Origin::Companion,
                        },
                        [
                            field_hit,
                            weight(file, method)
                                .max(weight(file, split(row.get_ref(1)?.as_str()?).0)),
                        ],
                    );
                }
                for edge in edges.get(&id).into_iter().flatten() {
                    let mut pair = edge.support;
                    let root = *incoming.get(&edge.caller).unwrap_or(&0.);
                    let receiver = *receiver_fields
                        .get(&(edge.caller, edge.line))
                        .unwrap_or(&0.);
                    pair[0] = pair[0].max(root).max(receiver);
                    pair[1] = pair[1].max(field_hit);
                    if method != field
                        && !crate::search::terms(method).split_whitespace().any(|w| {
                            crate::search::terms(field)
                                .split_whitespace()
                                .any(|s| s == w)
                        })
                    {
                        continue;
                    }
                    if method != field && root > 0. && pair[1] == 0. {
                        // The hit calling this wrapper corroborates the matching
                        // field, even if the field itself was not indexed as a hit.
                        let parts = crate::search::terms(field);
                        let terms = parts.split_whitespace().collect::<HashSet<_>>();
                        pair[1] = hits
                            .iter()
                            .filter(|((i, n), _)| *i == file && *n != field)
                            .map(|((_, n), v)| {
                                let parts = crate::search::terms(n);
                                let words = parts.split_whitespace().collect::<HashSet<_>>();
                                let similarity = terms.intersection(&words).count() as f32
                                    / terms.union(&words).count().max(1) as f32;
                                similarity * v.iter().map(|s| s.score).fold(0., f32::max)
                            })
                            .fold(0., f32::max);
                    }
                    if method != field && pair.contains(&0.) {
                        continue;
                    }
                    let seed = Seed {
                        file,
                        start: line,
                        end: line,
                        role,
                        symbol: field.into(),
                        confidence: edge.confidence,
                        origin: Origin::Companion,
                        score: 0.,
                    };
                    if method == field && role == Role::Read {
                        if receivers.contains(&id) {
                            for n in structural::initializers(
                                layouts,
                                src,
                                split(row.get_ref(1)?.as_str()?).0,
                                field,
                            ) {
                                facts.record(
                                    scope,
                                    Seed {
                                        start: n,
                                        end: n,
                                        symbol: field.into(),
                                        role: Role::Write,
                                        ..seed
                                    },
                                    pair,
                                );
                            }
                        }
                        facts.record(
                            scope,
                            Seed {
                                start: scope,
                                end,
                                symbol: seed.symbol.clone(),
                                role: Role::Definition,
                                ..seed
                            },
                            pair,
                        );
                    }
                    facts.record(scope, seed, pair);
                    facts.record(
                        edge.scope,
                        Seed {
                            file: edge.file,
                            start: edge.line,
                            end: edge.line,
                            role: Role::Call,
                            symbol: method.into(),
                            confidence: edge.confidence,
                            origin: Origin::Companion,
                            score: 0.,
                        },
                        pair,
                    );
                }
            }
        }

        for group in writers.into_values() {
            let divisor = (group.len() as f32).sqrt();
            for (mut writer, support) in group.into_values() {
                writer.confidence /= divisor;
                facts.record(writer.start, writer, support);
            }
        }
        facts.emit(self, seeds.len() * 2);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolved_forwarding_requires_both_visible_owners_and_current_bytes() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.to_str().unwrap();
        std::fs::write(
            root.join("view.rs"),
            "struct View { inner: Config }\nimpl View {\n fn compact(&mut self, on: bool) {\n self.inner.compact(on);\n }\n}",
        )?;
        std::fs::write(
            root.join("config.rs"),
            "struct Config { compact: bool }\nimpl Config {\n fn compact(&mut self, on: bool) {\n self.compact = on;\n }\n}",
        )?;
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        let run = |q: &str, visible: bool| -> Result<Vec<(usize, usize)>> {
            let mut plan = Plan {
                head: None,
                id: String::new(),
                project: project.into(),
                files: vec![],
                items: vec![],
                trace_items: vec![],
                limit: 2,
                semantic: false,
                offline: false,
            };
            let allowed = HashSet::from(["view.rs".to_owned(), "config.rs".to_owned()]);
            let file = plan.file(&allowed, "view.rs", None)?.unwrap();
            if visible {
                plan.file(&allowed, "config.rs", None)?;
            }
            let seed = Seed {
                file,
                start: 1,
                end: 1,
                symbol: "View".into(),
                origin: Origin::Search,
                role: Role::Definition,
                score: 1.,
                confidence: 1.,
            };
            plan.forwarding(&index, &[seed], q, &Layouts::default())?;
            Ok(plan.items.iter().map(|e| (e.file, e.start)).collect())
        };
        assert_eq!(run("View 如何转发给 Config", true)?, [(1, 4), (0, 4)]);
        assert!(run("View without Config", true)?.is_empty());
        assert!(run("View via Config", false)?.is_empty());
        std::fs::write(root.join("config.rs"), "struct Config;")?;
        assert!(run("View via Config", true)?.is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod regression {
    use super::*;
    fn empty() -> Plan {
        Plan {
            head: None,
            id: String::new(),
            project: String::new(),
            files: vec![],
            items: vec![],
            trace_items: vec![],
            limit: 12,
            semantic: false,
            offline: false,
        }
    }
    fn seed(file: usize, name: &str, start: usize, end: usize) -> Seed {
        Seed {
            file,
            start,
            end,
            symbol: name.into(),
            origin: Origin::Search,
            role: Role::Definition,
            score: 100.,
            confidence: 1.,
        }
    }
    #[test]
    fn field_and_reader_only_nominate_writers_of_the_same_symbol() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.to_str().unwrap();
        let path = "store.go";
        let src = "package store
type Cache struct {
 currentLimit int
}
type Other struct {
 currentLimit int
}
func (c *Cache) capacity() int { return c.currentLimit }
func (c *Cache) resize(n int) {
 c.currentLimit = n
}
func (o *Other) updateCurrentLimit(n int) { o.currentLimit = n }
func (c *Cache) initialize(n int) { c.currentLimit = n }
";
        std::fs::write(root.join(path), src)?;
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        let run = |seeds: &[Seed], query: &str| -> Result<Vec<_>> {
            let mut plan = empty();
            plan.project = project.into();
            plan.file(&HashSet::from([path.into()]), path, None)?
                .unwrap();
            plan.forwarding(&index, seeds, query, &Layouts::default())?;
            Ok(plan
                .items
                .iter()
                .filter(|e| e.role == Role::Definition)
                .map(|e| (e.start, e.end))
                .collect())
        };
        let q = "update capacity limit";
        let both = [seed(0, "currentLimit", 3, 3), seed(0, "capacity", 8, 8)];
        assert!(run(&[seed(0, "currentLimit", 3, 3)], q)?.is_empty());
        assert!(
            run(
                &[seed(0, "currentLimit", 6, 6), seed(0, "capacity", 8, 8)],
                q
            )?
            .is_empty()
        );
        assert!(run(&both, "update capacity")?.is_empty());
        for text in [
            q,
            "update currentLimit capacity",
            "update capacity `limit`",
            "update current limit capacity",
            "update `currentLimit` capacity",
        ] {
            // Both same-owner methods have exactly the same write and
            // reader support. An unrelated owner still has no vote.
            assert_eq!(run(&both, text)?, [(9, 11), (13, 13)], "{text}");
        }
        assert!(run(&both, "update capacity, not currentLimit")?.is_empty());
        assert!(run(&both, "update capacity, not `limit`")?.is_empty());
        assert!(run(&both, "update capacity\n\n```\nlimit\n```")?.is_empty());
        Ok(())
    }

    #[test]
    fn tuple_alias_uses_import_target_and_never_project_wide_spelling() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let project = root.to_str().unwrap();
        std::fs::write(
            root.join("lib.rs"),
            "mod real;\nmod unrelated;\nuse crate::real::Backend as Inner;\nstruct Proxy(Inner);\nimpl Proxy {\nfn size(&self)->usize { self.0.size() }\n}",
        )?;
        for (name, ty) in [("real.rs", "Backend"), ("unrelated.rs", "Inner")] {
            std::fs::write(
                root.join(name),
                format!(
                    "pub struct {ty} {{ size: usize }}\nimpl {ty} {{\npub fn size(&self)->usize {{\nself.size\n}}\n}}"
                ),
            )?;
        }
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        let run = |visible: bool| -> Result<Vec<String>> {
            let mut p = empty();
            p.project = project.into();
            let allowed = HashSet::from(["lib.rs".into(), "unrelated.rs".into(), "real.rs".into()]);
            p.file(&allowed, "lib.rs", None)?.unwrap();
            p.file(&allowed, "unrelated.rs", None)?.unwrap();
            if visible {
                p.file(&allowed, "real.rs", None)?.unwrap();
            }
            p.forwarding(
                &index,
                &[seed(0, "size", 6, 6)],
                "Proxy size",
                &Layouts::default(),
            )?;
            Ok(p.items
                .iter()
                .map(|e| p.files[e.file].path.clone())
                .collect())
        };
        let targets = run(true)?;
        assert!(!targets.iter().any(|p| p == "unrelated.rs"), "{targets:?}");
        assert!(targets.iter().any(|p| p == "real.rs"), "{targets:?}");
        assert!(run(false)?.is_empty());
        Ok(())
    }

    #[test]
    fn unrelated_accessor() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        std::fs::write(
            root.join("main.rs"),
            "fn size() -> usize { 7 }\nfn render() -> usize { size() }",
        )?;
        std::fs::write(
            root.join("other.rs"),
            "struct Cache { size: usize }\nimpl Cache {\n fn size(&self) -> usize {\n self.size\n }\n fn reset(&mut self) { self.size = 0; }\n}",
        )?;
        for args in [&["init", "-q"][..], &["add", "."]] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&root)
                    .status()?
                    .success()
            );
        }
        let db = rusqlite::Connection::open_in_memory()?;
        let project = root.to_str().unwrap();
        let index = CodeIndex::new(&db, project);
        index.refresh()?;
        let target: String = db.query_row(
            "SELECT f.path||':'||t.qualified FROM code_call c JOIN code_symbol t ON t.id=c.target
            JOIN code_file f ON t.file=f.id WHERE c.name='size'",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(target, "main.rs:size");
        let mut p = empty();
        p.project = project.into();
        let allowed = HashSet::from(["main.rs".to_string(), "other.rs".to_string()]);
        p.file(&allowed, "main.rs", None)?.unwrap();
        p.file(&allowed, "other.rs", None)?.unwrap();
        let mut other = seed(1, "reset", 6, 6);
        other.score = 40.;
        p.forwarding(
            &index,
            &[seed(0, "render", 2, 2), other],
            "render",
            &Layouts::default(),
        )?;
        assert!(p.items.is_empty());
        Ok(())
    }
    #[test]
    fn repeated_mentions_have_one_vote_and_weak_edges_cannot_borrow_the_leader() {
        let mut p = empty();
        p.files.push(File {
            path: "a.rs".into(),
            hash: "x".into(),
            lines: vec!["fn a() {}".into(), "fn b() {}".into()],
        });
        let direct = seed(0, "a", 1, 1);
        p.offer(&direct, 1, 1, direct.score);
        let mut facts = Facts::default();
        for confidence in [0.25, 0.5, 0.25] {
            let mut witness = seed(0, "b", 2, 2);
            witness.confidence = confidence;
            witness.origin = Origin::Companion;
            facts.record(2, witness, [direct.score, 0.]);
        }
        facts.emit(&mut p, usize::MAX);
        assert_eq!(p.items.len(), 2);
        assert_eq!(p.items[1].confidence, 0.5);
        assert!(p.items[1].score > 0. && p.items[1].score < p.items[0].score);
    }

    #[test]
    fn inline_body() {
        let mut p = empty();
        for (path, src) in [
            (
                "sample.py",
                "def run(ok):\n    if ok: send(payload)\n    return 1\ndef send(data): pass",
            ),
            ("external.py", "def payload(): pass"),
        ] {
            p.files.push(File {
                path: path.into(),
                hash: "x".into(),
                lines: src.lines().map(str::to_owned).collect(),
            });
        }
        p.offer(&seed(0, "send", 4, 4), 4, 4, 100.);
        p.offer(&seed(1, "payload", 1, 1), 1, 1, 80.);
        p.statements(&Layouts::default(), "send payload");
        assert!(!p.items.iter().any(|e| e.file == 0 && e.start == 2));
    }
    #[test]
    fn unrelated_guard() {
        let mut p = empty();
        p.files.push(File {
            path: "sample.py".into(),
            hash: "x".into(),
            lines: "def run(verbose):\n    if verbose:\n        log()\n    return compute()"
                .lines()
                .map(str::to_owned)
                .collect(),
        });
        p.offer(&seed(0, "compute", 4, 4), 4, 4, 100.);
        p.statements(&Layouts::default(), "compute");

        assert_eq!(p.items[0].start, 4);
    }
}
