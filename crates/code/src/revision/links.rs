//! Transient SQLite link resolution and site projection for revision graphs.

use super::{RevRelation, RevSymbol, RevisionGraph, UnresolvedCall};
use crate::{
    graph,
    provenance::{self, Provenance},
};
use anyhow::Result;
use rusqlite::{Connection, params};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn transient_schema() -> String {
    // The transient index starts from raw parser sites. The relation
    // linker would immediately write 'unresolved'/0.0 to every site for
    // which it finds no target. Initialize those defaults in the scratch
    // schema to avoid that redundant rewrite. The shared linker still
    // sets resolved/other evidence, and the revision projection ignores
    // rows without targets. The persistent index schema is untouched.
    include_str!("../schema.sql").replacen(
        "target INTEGER REFERENCES code_symbol ON DELETE SET NULL,\n resolution TEXT,\n confidence REAL,\n inference TEXT,",
        "target INTEGER REFERENCES code_symbol ON DELETE SET NULL,\n resolution TEXT DEFAULT 'unresolved',\n confidence REAL DEFAULT 0.0,\n inference TEXT,",
        1,
    )
}

/// Verify the persistent rows that a future localized linker will use.
/// Export equality alone can hide differences, e.g. an unresolved call's
/// receiver inference or an unmatched clone fingerprint. Compare per-column
/// call evidence and raw relation sites, including unresolved ones, using
/// stable identities rather than the database-specific row ids.
pub(super) fn same_link_inputs(
    scratch: &Connection,
    live: &Connection,
    project: &str,
) -> Result<bool> {
    let queries = [
        "SELECT f.path,s.stable_id,s.name,s.qualified,s.kind,s.first_line,s.last_line,
                s.signature,s.body_hash,s.similarity_sketch,s.is_test
         FROM code_symbol s JOIN code_file f ON f.id=s.file
         WHERE f.project=?1 ORDER BY s.id",
        "SELECT f.path,i.local,i.module,i.original,i.line,t.path,
                i.target IS NOT NULL,t.project=?1
         FROM code_import i JOIN code_file f ON f.id=i.file
         LEFT JOIN code_file t ON t.id=i.target
         WHERE f.project=?1 ORDER BY f.id,i.rowid",
        "SELECT f.path,i.trait_name,i.type_name,i.line
         FROM code_impl i JOIN code_file f ON f.id=i.file
         WHERE f.project=?1 ORDER BY f.id,i.rowid",
        "SELECT f.path,p.package FROM code_package p JOIN code_file f ON f.id=p.file
         WHERE f.project=?1 ORDER BY f.id",
        "SELECT f.path,m.module FROM code_go_module m JOIN code_file f ON f.id=m.file
         WHERE f.project=?1 ORDER BY f.id",
        "SELECT s.stable_id,c.name,c.receiver,c.line,c.col,c.inference,c.inferred_type,
                c.returned,t.stable_id,c.target IS NOT NULL,tf.project=?1,
                c.resolution,c.confidence,fw.path,c.forwarded IS NOT NULL,fw.project=?1,
                d.path,c.declared IS NOT NULL,d.project=?1
         FROM code_call c JOIN code_symbol s ON s.id=c.caller
         JOIN code_file f ON f.id=s.file
         LEFT JOIN code_symbol t ON t.id=c.target LEFT JOIN code_file tf ON tf.id=t.file
         LEFT JOIN code_file fw ON fw.id=c.forwarded LEFT JOIN code_file d ON d.id=c.declared
         WHERE f.project=?1 ORDER BY s.id,c.name,c.receiver,c.line,c.col",
        "SELECT s.stable_id,r.kind,r.name,
                CASE WHEN r.resolution='return_flow' AND
                     r.receiver LIKE 'return:' || r.target || ':%'
                     THEN 'return:' || substr(r.receiver,length('return:' || r.target || ':')+1)
                     WHEN r.resolution='return_flow' AND r.receiver='await:' || r.target
                     THEN 'await:'
                     ELSE r.receiver END AS receiver_key,
                r.line,r.inference,r.inferred_type,r.returned,t.stable_id,
                r.target IS NOT NULL,tf.project=?1,
                CASE WHEN r.target IS NOT NULL OR r.resolution='return_flow' THEN r.resolution END,
                CASE WHEN r.target IS NOT NULL THEN r.confidence END,
                CASE WHEN r.resolution='return_flow' THEN
                    (r.receiver LIKE 'return:' || r.target || ':%' OR r.receiver='await:' || r.target)
                    ELSE 1 END
         FROM code_rel r JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file
         LEFT JOIN code_symbol t ON t.id=r.target LEFT JOIN code_file tf ON tf.id=t.file
         WHERE f.project=?1 ORDER BY s.id,r.kind,r.name,receiver_key,r.line,t.stable_id",
        // If several parent types contribute the same method, the override
        // linker keeps the first conflicting derived row. Check parent order
        // within each source separately from the unordered relation facts.
        "SELECT s.stable_id,r.kind,r.name,r.receiver,r.line,t.stable_id
         FROM code_rel r JOIN code_symbol s ON s.id=r.src
         JOIN code_file f ON f.id=s.file JOIN code_symbol t ON t.id=r.target
         WHERE f.project=?1 AND r.kind IN ('IMPLEMENTS','EXTENDS','INHERITS')
         ORDER BY s.id,r.rowid",
    ];
    for query in queries {
        let mut expected = scratch.prepare(query)?;
        let mut actual = live.prepare(query)?;
        let columns = expected.column_count();
        let mut expected = expected.query(["revision"])?;
        let mut actual = actual.query([project])?;
        loop {
            match (expected.next()?, actual.next()?) {
                (None, None) => break,
                (Some(left), Some(right)) => {
                    for col in 0..columns {
                        use rusqlite::types::ValueRef;
                        let equal = match (left.get_ref(col)?, right.get_ref(col)?) {
                            (ValueRef::Real(a), ValueRef::Real(b)) => a.to_bits() == b.to_bits(),
                            (a, b) => a == b,
                        };
                        if !equal {
                            return Ok(false);
                        }
                    }
                }
                _ => return Ok(false),
            }
        }
    }
    Ok(true)
}

/// Link rows repeat stable IDs, relation kinds and site names many times.
/// Keep one copy of each distinct string while this temporary projection is
/// alive, and use compact keys for all lookup maps.
#[derive(Default)]
pub(super) struct LinkStrings {
    pub(super) ids: HashMap<Arc<str>, usize>,
    pub(super) values: Vec<Arc<str>>,
}

impl LinkStrings {
    pub(super) fn intern(&mut self, text: &str) -> usize {
        if let Some(&id) = self.ids.get(text) {
            return id;
        }
        let id = self.values.len();
        let value: Arc<str> = Arc::from(text);
        self.values.push(value.clone());
        self.ids.insert(value, id);
        id
    }

    pub(super) fn id(&self, text: &str) -> Option<usize> {
        self.ids.get(text).copied()
    }

    pub(super) fn text(&self, id: usize) -> &str {
        &self.values[id]
    }

    pub(super) fn shared(&mut self, text: &str) -> Arc<str> {
        let id = self.intern(text);
        self.values[id].clone()
    }

    pub(super) fn relation_key(
        &self,
        from: &str,
        kind: &str,
        line: usize,
        name: &str,
        receiver: &str,
    ) -> Option<RelationKey> {
        Some((
            self.id(from)?,
            self.id(kind)?,
            line,
            self.id(name)?,
            self.id(receiver)?,
        ))
    }

    fn call_key(&self, from: &str, line: usize, name: &str, receiver: &str) -> Option<CallKey> {
        Some((self.id(from)?, line, self.id(name)?, self.id(receiver)?))
    }

    fn import_key(&self, path: &str, line: usize) -> Option<ImportKey> {
        Some((self.id(path)?, line))
    }
}

type RelationKey = (usize, usize, usize, usize, usize);
type CallKey = (usize, usize, usize, usize);
type ImportKey = (usize, usize);

#[derive(Default)]
pub(crate) struct ResolvedLinks {
    pub(super) strings: LinkStrings,
    pub(super) similar: Vec<RevRelation>,
    pub(super) returns: Vec<RevRelation>,
    pub(super) overrides: Vec<RevRelation>,
    pub(super) relations: HashMap<RelationKey, LinkTarget>,
    pub(super) calls: HashMap<CallKey, Option<LinkTarget>>,
    pub(super) imports: HashMap<ImportKey, Option<usize>>,
}

enum SiteTarget<'a> {
    Symbol(&'a LinkTarget),
    Import(usize),
}

pub(crate) enum ResolvedSiteTarget<'a> {
    Symbol {
        to: &'a str,
        resolution: &'a str,
        confidence: f64,
    },
    File(&'a str),
}

pub(super) struct LinkTarget {
    id: usize,
    resolution: Option<usize>,
    confidence: Option<f64>,
}

/// A symbol's SQLite row ID can be translated once per graph read. Relation
/// and call rows then reuse interned IDs instead of joining and hashing stable
/// ID strings for every endpoint.
pub(super) struct LinkSymbol {
    pub(super) id: usize,
    pub(super) canonical: usize,
    pub(super) name: usize,
}

impl LinkTarget {
    fn exact_eq(&self, other: &Self, strings: &LinkStrings, other_strings: &LinkStrings) -> bool {
        strings.text(self.id) == other_strings.text(other.id)
            && self.resolution.map(|id| strings.text(id))
                == other.resolution.map(|id| other_strings.text(id))
            && self.confidence.map(f64::to_bits) == other.confidence.map(f64::to_bits)
    }

    fn apply(&self, strings: &LinkStrings, relation: &mut RevRelation) {
        relation.to_id = strings.text(self.id).to_owned();
        relation.resolution = self
            .resolution
            .map(|id| strings.text(id))
            .unwrap_or("resolved")
            .to_owned();
        relation.confidence = self.confidence.unwrap_or(0.0);
        relation.provenance = provenance::from_resolution(
            Some(relation.resolution.as_str()),
            Some(relation.confidence),
        );
    }
}

impl ResolvedLinks {
    pub(super) fn unresolved_call(&mut self, relation: &RevRelation) -> UnresolvedCall {
        UnresolvedCall {
            from_id: self.strings.shared(&relation.from_id),
            line: relation.line,
            name: self.strings.shared(&relation.call_name),
            receiver: self.strings.shared(&relation.call_receiver),
            resolution: self.strings.shared(&relation.resolution),
        }
    }
    pub(super) fn read(
        db: &Connection,
        project: &str,
        canonical_symbols: &[RevSymbol],
    ) -> Result<Self> {
        let mut links = Self::default();
        // The transient linker assigns symbol ids starting at 1. Generated
        // return-flow receivers contain a numeric caller id, which must be
        // translated when reading the same site from a persistent index.
        let canonical_ids = canonical_symbols
            .iter()
            .enumerate()
            .map(|(i, symbol)| (symbol.id.as_str(), i + 1))
            .collect::<HashMap<_, _>>();
        let indexed_symbols = links.read_symbols(db, project, &canonical_ids)?;
        let all = (i64::MIN, i64::MAX);
        links.read_range(db, project, &indexed_symbols, all, all)?;
        links.sort_derived(&canonical_ids)?;
        Ok(links)
    }

    pub(super) fn read_symbols(
        &mut self,
        db: &Connection,
        project: &str,
        canonical_ids: &HashMap<&str, usize>,
    ) -> Result<HashMap<i64, LinkSymbol>> {
        let mut stmt = db.prepare_cached(
            "SELECT s.id,s.stable_id,s.name FROM code_symbol s
             JOIN code_file f ON f.id=s.file WHERE f.project=?1",
        )?;
        let mut rows = stmt.query([project])?;
        let mut indexed = HashMap::with_capacity(canonical_ids.len());
        while let Some(row) = rows.next()? {
            let stable = row.get_ref(1)?.as_str()?;
            let canonical = *canonical_ids
                .get(stable)
                .ok_or_else(|| anyhow::anyhow!("unknown canonical symbol"))?;
            indexed.insert(
                row.get(0)?,
                LinkSymbol {
                    id: self.strings.intern(stable),
                    canonical,
                    name: self.strings.intern(row.get_ref(2)?.as_str()?),
                },
            );
        }
        Ok(indexed)
    }

    pub(super) fn read_calls(
        &mut self,
        db: &Connection,
        project: &str,
        indexed_symbols: &HashMap<i64, LinkSymbol>,
        symbols: (i64, i64),
    ) -> Result<()> {
        let mut stmt = db.prepare_cached(
            "SELECT c.caller,c.line,c.name,c.receiver,c.target,c.resolution,c.confidence
             FROM code_call c
             JOIN code_symbol s ON s.id=c.caller
             JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             WHERE c.caller BETWEEN ?2 AND ?3 ORDER BY c.col",
        )?;
        self.read_call_rows(
            stmt.query(params![project, symbols.0, symbols.1])?,
            indexed_symbols,
        )
    }

    pub(super) fn read_range(
        &mut self,
        db: &Connection,
        project: &str,
        indexed_symbols: &HashMap<i64, LinkSymbol>,
        symbols: (i64, i64),
        files: (i64, i64),
    ) -> Result<()> {
        let mut stmt = db.prepare_cached(
            "SELECT c.src,c.target,c.kind,c.line,c.name,c.receiver,c.resolution,c.confidence
             FROM code_rel c JOIN code_symbol s ON s.id=c.src
             JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             WHERE c.src BETWEEN ?2 AND ?3 AND c.target IS NOT NULL ORDER BY c.target,c.rowid",
        )?;
        self.read_relation_rows(
            stmt.query(params![project, symbols.0, symbols.1])?,
            indexed_symbols,
        )?;
        self.read_calls(db, project, indexed_symbols, symbols)?;
        let mut stmt = db.prepare_cached(
            "SELECT f.path,i.line,t.path,t.project FROM code_import i
             JOIN code_file f ON f.id=i.file AND f.project=?1
             LEFT JOIN code_file t ON t.id=i.target
             WHERE i.file BETWEEN ?2 AND ?3 ORDER BY i.rowid",
        )?;
        self.read_import_rows(stmt.query(params![project, files.0, files.1])?, project)
    }

    /// Reuse the already-resolved sites of unchanged sources. Only read their
    /// globally derived relations, which are always emitted in canonical order.
    pub(super) fn read_selected(
        db: &Connection,
        project: &str,
        canonical_symbols: &[RevSymbol],
        missing: &[i64],
    ) -> Result<Self> {
        let mut links = Self::default();
        let canonical_ids = canonical_symbols
            .iter()
            .enumerate()
            .map(|(i, s)| (s.id.as_str(), i + 1))
            .collect::<HashMap<_, _>>();
        let indexed_symbols = links.read_symbols(db, project, &canonical_ids)?;
        let missing = serde_json::to_string(missing)?;
        let mut stmt = db.prepare_cached(
            "SELECT c.src,c.target,c.kind,c.line,c.name,c.receiver,c.resolution,c.confidence
             FROM code_symbol s JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             JOIN code_rel c ON c.src=s.id
             WHERE s.file IN (SELECT value FROM json_each(?2)) AND c.target IS NOT NULL
             ORDER BY c.target,c.rowid",
        )?;
        links.read_relation_rows(stmt.query(params![project, missing])?, &indexed_symbols)?;
        // Sources with cached sites still contribute global derived edges.
        // Their relation keys are disjoint from the missing-source query.
        let mut stmt = db.prepare_cached(
            "SELECT c.src,c.target,c.kind,c.line,c.name,c.receiver,c.resolution,c.confidence
             FROM code_rel c INDEXED BY code_rel_by_kind
             JOIN code_symbol s ON s.id=c.src JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             WHERE c.kind IN ('SIMILAR_TO','OVERRIDES','DATA_FLOWS') AND c.target IS NOT NULL
             AND s.file NOT IN (SELECT value FROM json_each(?2)) ORDER BY c.target,c.rowid",
        )?;
        links.read_relation_rows(stmt.query(params![project, missing])?, &indexed_symbols)?;
        let mut stmt = db.prepare_cached(
            "SELECT c.caller,c.line,c.name,c.receiver,c.target,c.resolution,c.confidence
             FROM code_symbol s JOIN code_file sf ON sf.id=s.file AND sf.project=?1
             JOIN code_call c ON c.caller=s.id WHERE s.file IN (SELECT value FROM json_each(?2)) ORDER BY c.col",
        )?;
        links.read_call_rows(stmt.query(params![project, missing])?, &indexed_symbols)?;
        let mut stmt = db.prepare_cached(
            "SELECT f.path,i.line,t.path,t.project FROM code_import i
             JOIN code_file f ON f.id=i.file AND f.project=?1 LEFT JOIN code_file t ON t.id=i.target
             WHERE i.file IN (SELECT value FROM json_each(?2)) ORDER BY i.rowid",
        )?;
        links.read_import_rows(stmt.query(params![project, missing])?, project)?;
        links.sort_derived(&canonical_ids)?;
        Ok(links)
    }

    fn read_relation_rows(
        &mut self,
        mut rows: rusqlite::Rows<'_>,
        indexed_symbols: &HashMap<i64, LinkSymbol>,
    ) -> Result<()> {
        while let Some(row) = rows.next()? {
            let from = indexed_symbols
                .get(&row.get::<_, i64>(0)?)
                .ok_or_else(|| anyhow::anyhow!("unknown relation source"))?;
            let target = indexed_symbols
                .get(&row.get::<_, i64>(1)?)
                .ok_or_else(|| anyhow::anyhow!("unknown or cross-project relation target"))?;
            let kind = row.get_ref(2)?.as_str()?;
            let line = row.get::<_, i64>(3)? as usize;
            let name = row.get_ref(4)?.as_str()?;
            let mut receiver = std::borrow::Cow::Borrowed(row.get_ref(5)?.as_str()?);
            let resolution = row.get_ref(6)?.as_str_or_null()?;
            let confidence: Option<f64> = row.get(7)?;
            if resolution == Some("return_flow") {
                let id = target.canonical;
                if let Some((_, col)) = receiver
                    .strip_prefix("return:")
                    .and_then(|site| site.split_once(':'))
                {
                    receiver = format!("return:{id}:{col}").into();
                } else if receiver.starts_with("await:") {
                    receiver = format!("await:{id}").into();
                } else {
                    anyhow::bail!("unknown return-flow receiver");
                }
            }
            let derived = match (kind, resolution) {
                ("SIMILAR_TO", _) => Some((
                    &mut self.similar,
                    "body_hash",
                    0.95,
                    self.strings.text(from.name).to_owned(),
                )),
                ("DATA_FLOWS", Some("return_flow")) => Some((
                    &mut self.returns,
                    "body_hash",
                    0.95,
                    self.strings.text(from.name).to_owned(),
                )),
                ("OVERRIDES", _) => Some((&mut self.overrides, "derived", 0.85, name.to_owned())),
                _ => None,
            };
            if let Some((relations, default_resolution, default_confidence, call_name)) = derived {
                let resolution = resolution.unwrap_or(default_resolution);
                let confidence = confidence.unwrap_or(default_confidence);
                relations.push(RevRelation {
                    from_id: self.strings.text(from.id).to_owned(),
                    to_id: self.strings.text(target.id).to_owned(),
                    kind: kind.to_owned(),
                    line,
                    provenance: provenance::from_resolution(Some(resolution), Some(confidence)),
                    resolution: resolution.to_owned(),
                    confidence,
                    call_name,
                    call_receiver: receiver.to_string(),
                });
            }
            // Preserve every original key, including generated rows used by
            // exact certificate comparison, without copying stable IDs per edge.
            let strings = &mut self.strings;
            let key = (
                from.id,
                strings.intern(kind),
                line,
                strings.intern(name),
                strings.intern(&receiver),
            );
            let target = LinkTarget {
                id: target.id,
                resolution: resolution.map(|value| strings.intern(value)),
                confidence,
            };
            self.relations.insert(key, target);
        }
        Ok(())
    }

    fn read_call_rows(
        &mut self,
        mut rows: rusqlite::Rows<'_>,
        indexed_symbols: &HashMap<i64, LinkSymbol>,
    ) -> Result<()> {
        while let Some(row) = rows.next()? {
            let strings = &mut self.strings;
            let caller = indexed_symbols
                .get(&row.get::<_, i64>(0)?)
                .ok_or_else(|| anyhow::anyhow!("unknown call source"))?;
            let key = (
                caller.id,
                row.get::<_, i64>(1)? as usize,
                strings.intern(row.get_ref(2)?.as_str()?),
                strings.intern(row.get_ref(3)?.as_str()?),
            );
            let target = if let Some(id) = row.get::<_, Option<i64>>(4)? {
                let symbol = indexed_symbols
                    .get(&id)
                    .ok_or_else(|| anyhow::anyhow!("unknown or cross-project call target"))?;
                Some(LinkTarget {
                    id: symbol.id,
                    resolution: row
                        .get_ref(5)?
                        .as_str_or_null()?
                        .map(|value| strings.intern(value)),
                    confidence: row.get(6)?,
                })
            } else {
                None
            };
            // Raw call sites include the column, while RevRelation does not.
            // Preserve the linker's last-site-wins semantics for same-line calls.
            self.calls.insert(key, target);
        }
        Ok(())
    }

    fn read_import_rows(&mut self, mut rows: rusqlite::Rows<'_>, project: &str) -> Result<()> {
        while let Some(row) = rows.next()? {
            let target = row.get_ref(2)?.as_str_or_null()?;
            if target.is_some() {
                anyhow::ensure!(row.get_ref(3)?.as_str()? == project, "cross-project import");
            }
            let strings = &mut self.strings;
            let key = (
                strings.intern(row.get_ref(0)?.as_str()?),
                row.get::<_, i64>(1)? as usize,
            );
            self.imports
                .insert(key, target.map(|value| strings.intern(value)));
        }
        Ok(())
    }

    pub(super) fn sort_derived(&mut self, canonical_ids: &HashMap<&str, usize>) -> Result<()> {
        // Generated rows may retain their original SQLite rowids through
        // incremental reconciliation. Make their order independent of those
        // mutable ids, retaining the raw AST site order in the graph.
        for derived in [&mut self.similar, &mut self.returns, &mut self.overrides] {
            if derived.iter().any(|relation| {
                !canonical_ids.contains_key(relation.from_id.as_str())
                    || !canonical_ids.contains_key(relation.to_id.as_str())
            }) {
                anyhow::bail!("derived relation has an unknown canonical endpoint");
            }
            derived.sort_unstable_by(|a, b| {
                let key = |relation: &RevRelation| {
                    (
                        canonical_ids[relation.to_id.as_str()],
                        canonical_ids[relation.from_id.as_str()],
                    )
                };
                key(a)
                    .cmp(&key(b))
                    .then_with(|| a.call_name.cmp(&b.call_name))
                    .then_with(|| a.call_receiver.cmp(&b.call_receiver))
                    .then_with(|| a.line.cmp(&b.line))
                    .then_with(|| a.resolution.cmp(&b.resolution))
                    .then_with(|| a.confidence.total_cmp(&b.confidence))
            });
        }
        Ok(())
    }

    pub(super) fn exact_eq(&self, other: &Self) -> bool {
        let same_derived = |left: &[RevRelation], right: &[RevRelation]| {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(a, b)| a == b && a.confidence.to_bits() == b.confidence.to_bits())
        };
        same_derived(&self.similar, &other.similar)
            && same_derived(&self.returns, &other.returns)
            && same_derived(&self.overrides, &other.overrides)
            && self.relations.len() == other.relations.len()
            && self.calls.len() == other.calls.len()
            && self.imports.len() == other.imports.len()
            // Interned numbers are local to each read. Match by content;
            // persistent row order and transient row order may differ.
            && self.relations.iter().all(|(&(from, kind, line, name, receiver), target)| {
                let strings = &self.strings;
                other.strings.relation_key(strings.text(from), strings.text(kind), line, strings.text(name), strings.text(receiver))
                    .and_then(|key| other.relations.get(&key))
                    .is_some_and(|value| target.exact_eq(value, strings, &other.strings))
            })
            && self.calls.iter().all(|(&(from, line, name, receiver), target)| {
                let strings = &self.strings;
                other.strings.call_key(strings.text(from), line, strings.text(name), strings.text(receiver))
                    .and_then(|key| other.calls.get(&key))
                    .is_some_and(|value| match (target, value) {
                        (Some(a), Some(b)) => a.exact_eq(b, strings, &other.strings),
                        (None, None) => true,
                        _ => false,
                    })
            })
            && self.imports.iter().all(|(&(path, line), target)| {
                other.strings.import_key(self.strings.text(path), line).and_then(|key| other.imports.get(&key))
                    .is_some_and(|value| target.map(|id| self.strings.text(id)) == value.map(|id| other.strings.text(id)))
            })
    }

    fn lookup_target(
        &self,
        kind: &str,
        relation: impl FnOnce() -> Option<RelationKey>,
        call: impl FnOnce() -> Option<CallKey>,
        import: impl FnOnce() -> Option<ImportKey>,
    ) -> Option<SiteTarget<'_>> {
        match kind {
            "USES_TYPE"
            | "PARAM_TYPE"
            | "RETURNS_TYPE"
            | "IMPLEMENTS"
            | "EXTENDS"
            | "INHERITS"
            | "READS_FIELD"
            | "WRITES_FIELD"
            | "ACCESSES"
            | "CONSTRUCTS"
            | "ASYNC_CALLS"
            | "DATA_FLOWS"
            | "RESOURCE_DEPENDS_ON"
            | "TESTS" => self.relations.get(&relation()?).map(SiteTarget::Symbol),
            "CALLS" => self.calls.get(&call()?)?.as_ref().map(SiteTarget::Symbol),
            "IMPORTS" => self.imports.get(&import()?)?.map(SiteTarget::Import),
            _ => None,
        }
    }

    pub(super) fn apply_relation(&self, relation: &mut RevRelation) {
        let target = self.lookup_target(
            &relation.kind,
            || {
                self.strings.relation_key(
                    &relation.from_id,
                    &relation.kind,
                    relation.line,
                    &relation.call_name,
                    &relation.call_receiver,
                )
            },
            || {
                self.strings.call_key(
                    &relation.from_id,
                    relation.line,
                    &relation.call_name,
                    &relation.call_receiver,
                )
            },
            || {
                self.strings
                    .import_key(relation.from_id.trim_start_matches("file:"), relation.line)
            },
        );
        match target {
            Some(SiteTarget::Symbol(target)) => target.apply(&self.strings, relation),
            Some(SiteTarget::Import(id)) => {
                relation.to_id = format!("file:{}", self.strings.text(id));
                relation.resolution = "import_resolved".into();
                relation.confidence = 1.0;
                relation.provenance = Provenance::Extracted;
            }
            None => {}
        }
    }

    pub(crate) fn packed_ids(&self, value: &str) -> (Option<usize>, Option<usize>) {
        (
            self.strings.id(value),
            self.strings.id(value.trim_start_matches("file:")),
        )
    }

    pub(crate) fn packed_target(
        &self,
        kind: &str,
        line: usize,
        ids: [Option<usize>; 5],
    ) -> Option<ResolvedSiteTarget<'_>> {
        let [from, kind_id, name, receiver, import] = ids;
        match self.lookup_target(
            kind,
            || Some((from?, kind_id?, line, name?, receiver?)),
            || Some((from?, line, name?, receiver?)),
            || Some((import?, line)),
        )? {
            SiteTarget::Symbol(target) => Some(ResolvedSiteTarget::Symbol {
                to: self.strings.text(target.id),
                resolution: target
                    .resolution
                    .map(|id| self.strings.text(id))
                    .unwrap_or("resolved"),
                confidence: target.confidence.unwrap_or(0.0),
            }),
            SiteTarget::Import(id) => Some(ResolvedSiteTarget::File(self.strings.text(id))),
        }
    }

    pub(crate) fn unresolved_site(
        &mut self,
        from: &str,
        line: usize,
        name: &str,
        receiver: &str,
        resolution: &str,
    ) -> UnresolvedCall {
        UnresolvedCall {
            from_id: self.strings.shared(from),
            line,
            name: self.strings.shared(name),
            receiver: self.strings.shared(receiver),
            resolution: self.strings.shared(resolution),
        }
    }

    pub(super) fn append_derived(&mut self, graph: &mut RevisionGraph) {
        for mut relation in std::mem::take(&mut self.similar)
            .into_iter()
            .chain(std::mem::take(&mut self.returns))
        {
            self.apply_relation(&mut relation);
            if keep_relation(&relation) {
                graph.relations.push(relation);
            }
        }
        graph
            .relations
            .extend(self.overrides.drain(..).filter(keep_relation));
    }

    pub(super) fn apply(mut self, graph: &mut RevisionGraph) {
        for relation in &mut graph.relations {
            self.apply_relation(relation);
        }
        graph.relations.retain(keep_relation);
        self.append_derived(graph);
    }
}

pub(super) fn keep_relation(relation: &RevRelation) -> bool {
    keep_site(&relation.to_id, &relation.kind, &relation.resolution)
}

pub(crate) fn keep_site(to: &str, kind: &str, resolution: &str) -> bool {
    !to.starts_with("unresolved:") || kind != "CALLS" && resolution != graph::CONSTRUCTOR_CANDIDATE
}
