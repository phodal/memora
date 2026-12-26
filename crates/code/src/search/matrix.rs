//! One lazily loaded project per long-lived reader. Source text, queries and
//! search results are never cached. The database remains authoritative.
use super::{CodeIndex, Scores, dense::Dense};
use crate::IndexTimer;
use anyhow::{Result, ensure};
use memora_model::{DIM, Unit};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use std::sync::Mutex;

mod capacity;
use capacity::Capacity;

const ROW_BYTES: usize = DIM * size_of::<f32>();
// The established small-index search uses a shortlist. Larger snapshots
// previously streamed every candidate. Capacity must not opt them into pruning.
const SHORTLIST_MAX_ROWS: usize = (256 << 20) / ROW_BYTES;

#[derive(Default)]
pub struct VectorCache(Mutex<Option<Snapshot>>);

#[derive(PartialEq)]
struct Key {
    database: String,
    project: String,
    scope: i64,
    namespace: [u8; 32],
    revision: [u8; 16],
}

struct Snapshot {
    key: Key,
    through: i64,
    // AUTOINCREMENT binding and fill IDs distinguish deleted/reused SQLite
    // rows and in-place vector rewrites, even across linked worktrees.
    generations: Vec<(i64, i64)>,
    rows: Vec<(i64, Option<i64>)>,
    vectors: Vec<[f32; DIM]>,
    ann: Option<super::ann::AnnIndex>,
    // Remember a rejected snapshot without keeping any vector storage.
    required: Option<usize>,
    briefs: usize,
}

impl VectorCache {
    /// Called by the background indexer when its queue drains. Query clients
    /// may still synchronize their own snapshot at any point during encoding.
    pub fn warm(&self, index: &CodeIndex<'_>) -> Result<Option<usize>> {
        if std::env::var_os("MEMORA_INDEX_MATRIX").as_deref() == Some(std::ffi::OsStr::new("0")) {
            return Ok(None);
        }
        let Ok(mut slot) = self.0.try_lock() else {
            return Ok(None);
        };
        Snapshot::sync(index, &mut slot)
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.0.lock() {
            *guard = None;
        }
    }

    pub(super) fn scan(&self, index: &CodeIndex<'_>, q: &Unit, dense: &mut Dense) -> Option<usize> {
        if std::env::var_os("MEMORA_INDEX_MATRIX").as_deref() == Some(std::ffi::OsStr::new("0")) {
            return None;
        }
        let Ok(mut guard) = self.0.lock() else {
            return None;
        };
        let mut timer = IndexTimer::start();
        let loaded = Snapshot::sync(index, &mut guard).ok()??;
        timer.lap("matrix.sync", loaded);
        let matrix = guard.as_ref()?;
        if let Some(index_ann) = matrix.ann.as_ref() {
            let (mean, variance) = sample_background(&matrix.vectors, q.values());
            dense.set_background(mean, variance);
            let hits = index_ann.search_eligible(q.values(), Some(&matrix.vectors), |row| {
                !index.refine || matrix.rows[row].1.is_none()
            });
            timer.lap("matrix.ann", hits.len());
            for (row, sim) in hits {
                let (id, chunk) = matrix.rows[row];
                dense.push(id, chunk, sim);
            }
        } else {
            let dots = multiply(&matrix.vectors, q.values());
            timer.lap("matrix.dot", dots.len());
            for (&(id, chunk), sim) in matrix.rows.iter().zip(dots) {
                if !index.refine || chunk.is_none() {
                    dense.push(id, chunk, sim);
                }
            }
        }
        Some(matrix.briefs)
    }

    /// Large resident snapshots previously streamed every candidate.
    /// Capacity must not opt them into the 1,536-row shortlist.
    pub(super) fn exceeds_shortlist_rows(&self) -> bool {
        // A poisoned lock must fail safe: assume large so the shortlist cap
        // is not applied to a snapshot whose size we cannot verify.
        let Ok(guard) = self.0.lock() else {
            return true;
        };
        guard
            .as_ref()
            .is_some_and(|matrix| matrix.rows.len() > SHORTLIST_MAX_ROWS)
    }

    /// Score every resident row for action/anchor evidence. Unlike the primary
    /// scan, this keeps the full set and does not apply the primary shortlist.
    pub(super) fn score_goals(
        &self,
        index: &CodeIndex<'_>,
        action: Option<&Unit>,
        anchor: Option<&Unit>,
        scores: &mut Scores,
    ) -> Option<()> {
        if action.is_none() && anchor.is_none() {
            return Some(());
        }
        if std::env::var_os("MEMORA_INDEX_MATRIX").as_deref() == Some(std::ffi::OsStr::new("0")) {
            return None;
        }
        let Ok(mut guard) = self.0.lock() else {
            return None;
        };
        let mut timer = IndexTimer::start();
        Snapshot::sync(index, &mut guard).ok()??;
        let matrix = guard.as_ref()?;
        let action_dots = action.map(|query| multiply(&matrix.vectors, query.values()));
        let anchor_dots = anchor.map(|query| multiply(&matrix.vectors, query.values()));
        timer.lap(
            "matrix.goals",
            action_dots.as_ref().map_or(0, Vec::len) + anchor_dots.as_ref().map_or(0, Vec::len),
        );
        for (i, &(symbol, chunk)) in matrix.rows.iter().enumerate() {
            if index.refine && chunk.is_some() {
                continue;
            }
            let candidate = scores.entry(symbol).or_default();
            if let Some(dots) = &action_dots {
                let score = dots[i].clamp(-1., 1.);
                if score.is_finite() {
                    candidate.action = Some(candidate.action.unwrap_or(-1.).max(score));
                }
            }
            if let Some(dots) = &anchor_dots {
                let score = dots[i].clamp(-1., 1.);
                if score.is_finite() {
                    candidate.anchor = Some(candidate.anchor.unwrap_or(-1.).max(score));
                }
            }
        }
        Some(())
    }
}

impl Snapshot {
    fn rebuild_ann(&mut self) {
        self.ann = super::ann::enabled(self.vectors.len())
            .then(|| super::ann::AnnIndex::build(&self.vectors));
    }
}

fn sample_background(vectors: &[[f32; DIM]], query: &[f32]) -> (f64, f64) {
    if vectors.is_empty() {
        return (0., 0.);
    }
    let step = (vectors.len() / 2048).max(1);
    let mut scores = Vec::new();
    for row in vectors.iter().step_by(step) {
        let sim = query
            .iter()
            .zip(row.iter())
            .map(|(a, b)| a * b)
            .sum::<f32>()
            .clamp(-1., 1.);
        scores.push(f64::from(sim));
    }
    let n = scores.len() as f64;
    let mean = scores.iter().sum::<f64>() / n;
    let variance = scores.iter().map(|s| (s - mean).powi(2)).sum::<f64>() / n;
    (mean, variance)
}

impl Snapshot {
    fn sync(index: &CodeIndex<'_>, slot: &mut Option<Self>) -> Result<Option<usize>> {
        let held = slot
            .as_ref()
            .map_or(0, |m| m.vectors.capacity() * ROW_BYTES);
        let limit = Capacity::detect(held);
        let result = Self::sync_bounded(index, slot, limit);
        if result.is_err() {
            *slot = None;
            IndexTimer::start().record("matrix.fallback", "load_error", 0, limit.rows * ROW_BYTES);
        }
        result
    }

    fn reject(&mut self, need: usize, cap: Capacity) -> Result<Option<usize>> {
        self.required = Some(need);
        self.rows = Vec::new();
        self.generations = Vec::new();
        self.vectors = Vec::new();
        self.ann = None;
        self.briefs = 0;
        IndexTimer::start().record("matrix.fallback", cap.reason, need, cap.rows * ROW_BYTES);
        Ok(None)
    }

    fn sync_bounded(
        index: &CodeIndex<'_>,
        slot: &mut Option<Self>,
        cap: Capacity,
    ) -> Result<Option<usize>> {
        let db = index.db;
        let Some(path) = db.path().filter(|p| !p.is_empty()) else {
            return Ok(None);
        };
        if !db.is_autocommit() {
            return Ok(None);
        }
        // Read the high-water mark and all needed rows from one WAL snapshot.
        // Do not keep a transaction over model I/O or pending body requests.
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Deferred)?;
        let Some((key, through)) = tx
            .query_row(
                "SELECT p.id,p.namespace,e.token,(SELECT coalesce(max(seq),0) FROM code_filled)
             FROM code_scope p JOIN code_revision e ON e.scope=p.id WHERE p.project=?",
                [index.project],
                |r| {
                    Ok((
                        Key {
                            database: path.into(),
                            project: index.project.into(),
                            scope: r.get(0)?,
                            namespace: r.get(1)?,
                            revision: r.get(2)?,
                        },
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?
        else {
            *slot = None;
            return Ok(None);
        };
        if let Some(m) = slot.as_mut()
            && m.key == key
        {
            if let Some(need) = m.required
                && need > cap.rows
            {
                return m.reject(need, cap);
            }
            if m.rows.len() > cap.rows {
                return m.reject(m.rows.len(), cap);
            }
        }
        let reload = slot.as_ref().is_none_or(|m| {
            m.required.is_some()
                || m.vectors.capacity() > cap.rows
                || m.key.project != key.project
                || m.key.scope != key.scope
                || m.key.database != key.database
                || m.key.namespace != key.namespace
        });
        let mut delta = None;
        if !reload
            && let Some(previous) = slot.as_mut()
            && previous.key.revision != key.revision
        {
            // Reconcile only small integer keys. Unmodified vectors stay resident.
            let mut live = std::collections::HashSet::new();
            let mut stmt = tx.prepare(
                "SELECT r.id,coalesce(d.seq,0) FROM code_ref r
                LEFT JOIN code_filled d ON d.input=r.input
                WHERE r.scope=? AND (r.symbol IS NOT NULL OR r.chunk IS NOT NULL)
                AND (d.seq IS NOT NULL OR EXISTS (
                    SELECT 1 FROM code_vector v WHERE v.id=r.input AND v.vector IS NOT NULL))",
            )?;
            let mut rows = stmt.query([key.scope])?;
            while let Some(row) = rows.next()? {
                live.insert((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?));
                if live.len() > cap.rows {
                    previous.key = key;
                    return previous.reject(live.len(), cap);
                }
            }
            for i in (0..previous.rows.len()).rev() {
                if !live.remove(&previous.generations[i]) {
                    previous.generations.swap_remove(i);
                    let (_, chunk) = previous.rows.swap_remove(i);
                    previous.briefs -= usize::from(chunk.is_none());
                    previous.vectors.swap_remove(i);
                }
            }
            previous.key.revision = key.revision;
            let mut ids = live.into_iter().map(|(id, _)| id).collect::<Vec<_>>();
            ids.sort_unstable();
            delta = Some(serde_json::to_string(&ids)?);
        }
        if reload {
            *slot = Some(Self {
                key,
                through: 0,
                generations: Vec::new(),
                rows: Vec::new(),
                vectors: Vec::new(),
                ann: None,
                required: None,
                briefs: 0,
            });
        }
        let matrix = slot.as_mut().unwrap();
        if reload {
            // Check the narrow fill ledger before reading large BLOBs. A
            // constrained reader should not allocate its entire budget only
            // to discover the index is too big. The append loop also checks
            // untracked/legacy vectors and bodies added after warmup.
            let count = tx.query_row(
                "SELECT count(*) FROM code_ref r JOIN code_filled d ON d.input=r.input
                WHERE r.scope=? AND (r.symbol IS NOT NULL OR r.chunk IS NOT NULL)",
                [matrix.key.scope],
                |r| r.get::<_, i64>(0),
            )? as usize;
            if count > cap.rows {
                return matrix.reject(count, cap);
            }
            matrix.vectors.try_reserve_exact(count)?;
        }
        if !reload && delta.is_none() && through <= matrix.through {
            return Ok(Some(0));
        }
        IndexTimer::start().record(
            "matrix.capacity",
            cap.reason,
            cap.rows,
            cap.rows * ROW_BYTES,
        );
        let before = matrix.rows.len();
        let sql = if delta.is_some() {
            "SELECT coalesce(r.symbol,c.symbol),r.chunk,v.vector,r.id,coalesce(d.seq,0)
             FROM json_each(?2) x CROSS JOIN code_ref r ON r.id=x.value
             LEFT JOIN code_filled d ON d.input=r.input
             CROSS JOIN code_vector v ON v.id=r.input
             LEFT JOIN code_chunk c ON c.id=r.chunk
             WHERE r.scope=?1 AND v.vector IS NOT NULL"
        } else if reload {
            "SELECT coalesce(r.symbol,c.symbol),r.chunk,v.vector,r.id,coalesce(d.seq,0)
             FROM code_ref r CROSS JOIN code_vector v ON v.id=r.input
             LEFT JOIN code_filled d ON d.input=r.input
             LEFT JOIN code_chunk c ON c.id=r.chunk
             WHERE r.scope=?1 AND (r.symbol IS NOT NULL OR r.chunk IS NOT NULL)
               AND v.vector IS NOT NULL"
        } else {
            "SELECT coalesce(r.symbol,c.symbol),r.chunk,v.vector,r.id,d.seq
             FROM code_filled d CROSS JOIN code_ref r ON r.input=d.input
             CROSS JOIN code_vector v ON v.id=d.input
             LEFT JOIN code_chunk c ON c.id=r.chunk
             WHERE r.scope=?1 AND d.seq>?2 AND (r.symbol IS NOT NULL OR r.chunk IS NOT NULL)
               AND v.vector IS NOT NULL"
        };
        let mut stmt = tx.prepare(sql)?;
        let mut rows = if let Some(ids) = delta {
            stmt.query(params![matrix.key.scope, ids])?
        } else if reload {
            stmt.query([matrix.key.scope])?
        } else {
            stmt.query(params![matrix.key.scope, matrix.through])?
        };
        while let Some(row) = rows.next()? {
            let data = row.get_ref(2)?.as_blob()?;
            if data.len() != DIM * 4 {
                continue;
            }
            if matrix.rows.len() == cap.rows {
                return matrix.reject(matrix.rows.len() + 1, cap);
            }
            if matrix.vectors.len() == matrix.vectors.capacity() {
                matrix
                    .vectors
                    .try_reserve_exact(4096.min(cap.rows - matrix.rows.len()))?;
            }
            let values = data.as_chunks::<4>().0;
            matrix
                .vectors
                .push(std::array::from_fn(|i| f32::from_le_bytes(values[i])));
            let chunk = row.get::<_, Option<i64>>(1)?;
            matrix.briefs += usize::from(chunk.is_none());
            matrix.rows.push((row.get(0)?, chunk));
            matrix.generations.push((row.get(3)?, row.get(4)?));
        }
        drop(rows);
        drop(stmt);
        tx.commit()?;
        ensure!(
            matrix.vectors.len() == matrix.rows.len(),
            "incomplete matrix"
        );
        matrix.through = through;
        matrix.rebuild_ann();
        Ok(Some(matrix.rows.len() - before))
    }
}

// The streaming path accumulates dimensions in order. Process independent
// rows together to keep that exact order (including ties and the 0.3 cutoff)
// without serializing the entire dot-product loop on one add dependency.
fn ordered_dots(rows: &[[f32; DIM]], query: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(rows.len());
    let (blocks, tail) = rows.as_chunks::<8>();
    for block in blocks {
        let mut dots = [0.0; 8];
        for (column, &q) in query.iter().enumerate() {
            for (dot, row) in dots.iter_mut().zip(block) {
                *dot += q * row[column];
            }
        }
        out.extend(dots);
    }
    out.extend(
        tail.iter()
            .map(|row| row.iter().zip(query).map(|(a, b)| a * b).sum::<f32>()),
    );
    out
}

fn multiply(rows: &[[f32; DIM]], query: &[f32]) -> Vec<f32> {
    assert_eq!(query.len(), DIM);
    if rows.is_empty() {
        return Vec::new();
    }
    #[cfg(target_os = "macos")]
    if rows.len() > SHORTLIST_MAX_ROWS {
        return ordered_dots(rows, query);
    }
    #[cfg(target_os = "macos")]
    {
        #[link(name = "Accelerate", kind = "framework")]
        unsafe extern "C" {
            fn cblas_sgemv(
                order: i32,
                trans: i32,
                m: i32,
                n: i32,
                alpha: f32,
                a: *const f32,
                lda: i32,
                x: *const f32,
                inc_x: i32,
                beta: f32,
                y: *mut f32,
                inc_y: i32,
            );
        }
        const ROW_MAJOR: i32 = 101;
        const NO_TRANSPOSE: i32 = 111;
        let mut out = vec![0f32; rows.len()];
        let m = i32::try_from(rows.len()).unwrap();
        // SAFETY: each contiguous row has exactly DIM floats, row stride DIM.
        // The unit-stride inputs and the distinct output have lengths DIM
        // and m respectively. Accelerate completes synchronously.
        unsafe {
            cblas_sgemv(
                ROW_MAJOR,
                NO_TRANSPOSE,
                m,
                DIM as i32,
                1.0,
                rows.as_ptr().cast(),
                DIM as i32,
                query.as_ptr(),
                1,
                0.0,
                out.as_mut_ptr(),
                1,
            )
        };
        out
    }
    #[cfg(not(target_os = "macos"))]
    ordered_dots(rows, query)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn blocks_and_remainder_preserve_streaming_rounding() {
        let query = Unit::new((0..DIM).map(|i| (i as f32).sin()).collect()).unwrap();
        let rows = (0..19)
            .map(|i| std::array::from_fn(|j| ((i + 3 * j) as f32).cos() / 32.))
            .collect::<Vec<_>>();
        for (row, score) in rows.iter().zip(ordered_dots(&rows, query.values())) {
            let bytes = row.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<_>>();
            assert_eq!(query.similarity(&bytes), Some(score));
        }
    }

    #[test]
    fn row_major_scores_do_not_mix_neighbours() {
        let mut q = [0.; DIM];
        q[0] = 0.25;
        q[DIM - 1] = -0.75;
        let mut rows = [[0.; DIM]; 3];
        rows[0][0] = 1.;
        rows[1][DIM - 1] = 1.;
        rows[2][1] = 1.;
        assert!(multiply(&[], &q).is_empty());
        assert_eq!(multiply(&rows, &q), [0.25, -0.75, 0.]);
    }

    #[test]
    fn capacity_rejection_drops_all_rows_and_recovers_on_growth_or_revision() -> Result<()> {
        let file = tempfile::NamedTempFile::new()?;
        let db = rusqlite::Connection::open(file.path())?;
        db.execute_batch(
            "CREATE TABLE code_scope(id,project,namespace);
            INSERT INTO code_scope VALUES(1,'fixture',zeroblob(32));
            CREATE TABLE code_revision(scope,token);
            INSERT INTO code_revision VALUES(1,zeroblob(16));
            CREATE TABLE code_vector(id,vector);
            INSERT INTO code_vector VALUES(1,zeroblob(4096)),(2,zeroblob(4096));
            CREATE TABLE code_filled(seq,input);
            INSERT INTO code_filled VALUES(1,1);
            CREATE TABLE code_chunk(id,symbol);
            INSERT INTO code_chunk VALUES(3,10);
            CREATE TABLE code_ref(id,scope,input,symbol,chunk);
            INSERT INTO code_ref VALUES(1,1,1,10,NULL),(2,1,1,11,NULL),(3,1,2,NULL,3);",
        )?;
        let index = CodeIndex::new(&db, "fixture");
        let capacity = |rows| Capacity {
            rows,
            reason: "test",
        };
        let mut slot = None;
        // Two aliases are two resident rows, even though they share one input.
        db.execute("UPDATE code_vector SET vector=NULL WHERE id=2", [])?;
        assert_eq!(
            Snapshot::sync_bounded(&index, &mut slot, capacity(1))?,
            None
        );
        assert_eq!(slot.as_ref().unwrap().vectors.capacity(), 0);
        assert_eq!(
            Snapshot::sync_bounded(&index, &mut slot, capacity(2))?,
            Some(2)
        );
        // Incremental fill without a revision change must also enforce the cap.
        db.execute_batch(
            "UPDATE code_vector SET vector=zeroblob(4096) WHERE id=2;
            INSERT INTO code_filled VALUES (2,2);",
        )?;
        assert_eq!(
            Snapshot::sync_bounded(&index, &mut slot, capacity(2))?,
            None
        );
        let rejected = slot.as_ref().unwrap();
        assert!(
            rejected.rows.is_empty()
                && rejected.generations.is_empty()
                && rejected.vectors.is_empty()
        );
        assert_eq!(rejected.briefs, 0);
        assert_eq!(
            Snapshot::sync_bounded(&index, &mut slot, capacity(3))?,
            Some(3)
        );
        assert_eq!(
            Snapshot::sync_bounded(&index, &mut slot, capacity(1))?,
            None
        );
        db.execute_batch(
            "DELETE FROM code_ref WHERE id>1;UPDATE code_revision SET token=randomblob(16);",
        )?;
        assert_eq!(
            Snapshot::sync_bounded(&index, &mut slot, capacity(1))?,
            Some(1)
        );
        assert_eq!(slot.unwrap().rows, [(10, None)]);
        Ok(())
    }

    #[test]
    fn warm_only_loads_changed_bindings_and_matches_a_fresh_snapshot() -> Result<()> {
        use crate::TrackedTree;
        use std::{fs, process::Command};
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        for name in ["first", "second", "third"] {
            fs::write(
                root.join(format!("{name}.rs")),
                format!("fn {name}() {{}}\n"),
            )?;
        }
        git(&["add", "."]);
        let db = rusqlite::Connection::open(root.join("index.sqlite"))?;
        let project = root.to_str().unwrap();
        let index = CodeIndex::new(&db, project);
        let cache = VectorCache::default();
        let refresh = |namespace: u8| -> Result<()> {
            let tree = TrackedTree::read(project)?;
            index.refresh_tree(&tree, |_, _| Ok(()))?;
            index.bind_worktree(&tree, &[namespace; 32], || Ok(()))?;
            let mut queue = index.automatic_queue(&[], &[])?;
            while let Some(batch) = queue.take(false, 32, 3000)? {
                let vectors = batch
                    .texts()
                    .iter()
                    .map(|text| {
                        let mut values = vec![0.; DIM];
                        values[text.len() % DIM] = 1.;
                        Unit::new(values)
                    })
                    .collect::<Result<Vec<_>>>()?;
                queue.commit(batch, vectors)?;
            }
            Ok(())
        };
        let resident = |c: &VectorCache| {
            let guard = c.0.lock().unwrap();
            let m = guard.as_ref().unwrap();
            assert_eq!(m.generations.len(), m.rows.len());
            let mut rows = m
                .rows
                .iter()
                .copied()
                .zip(m.vectors.iter().copied())
                .collect::<Vec<_>>();
            rows.sort_by_key(|r| r.0);
            rows
        };
        let check = || -> Result<usize> {
            let loaded = cache.warm(&index)?.unwrap();
            assert_eq!(cache.warm(&index)?, Some(0));
            let fresh = VectorCache::default();
            fresh.warm(&index)?;
            assert_eq!(resident(&cache), resident(&fresh));
            Ok(loaded)
        };
        refresh(7)?;
        // Include vectors written before the fill cursor existed.
        db.execute("DELETE FROM code_filled", [])?;
        let full = check()?;
        assert!(full >= 3);
        fs::write(root.join("first.rs"), "fn replacement() { second(); }\n")?;
        refresh(7)?;
        let delta = check()?;
        assert!(delta > 0 && delta < resident(&cache).len());
        git(&["mv", "second.rs", "renamed.rs"]);
        git(&["rm", "-qf", "third.rs"]);
        refresh(7)?;
        check()?;
        let input: i64 = db.query_row(
            "SELECT input FROM code_ref WHERE symbol IS NOT NULL AND input IS NOT NULL LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        db.execute(
            "UPDATE code_vector SET vector=zeroblob(?1) WHERE id=?2",
            params![(DIM * 4) as i64, input],
        )?;
        assert!(check()? > 0);
        db.execute("UPDATE code_vector SET vector=NULL WHERE id=?", [input])?;
        assert_eq!(check()?, 0);
        refresh(7)?;
        assert!(check()? > 0);
        refresh(9)?;
        assert_eq!(check()?, resident(&cache).len());
        Ok(())
    }

    #[test]
    fn goal_scores_match_the_sqlite_vector_scan() -> Result<()> {
        use crate::TrackedTree;
        use std::{fs, process::Command};

        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q"]);
        fs::write(
            root.join("save.rs"),
            "fn save_invoice() { persist(); }\nfn persist() {}\n",
        )?;
        fs::write(root.join("load.rs"), "fn load_invoice() { fetch(); }\n")?;
        git(&["add", "."]);
        let db = rusqlite::Connection::open(root.join("index.sqlite"))?;
        let index = CodeIndex::new(&db, root.to_str().unwrap());
        index.refresh()?;
        let tree = TrackedTree::read(root.to_str().unwrap())?;
        index.bind_worktree(&tree, &[7; 32], || Ok(()))?;
        let mut queue = index.automatic_queue(&[], &[])?;
        let mut serial = 0usize;
        while let Some(batch) = queue.take(false, 32, 3000)? {
            let vectors = batch
                .texts()
                .iter()
                .map(|_| {
                    serial += 1;
                    let mut values = vec![0.01; DIM];
                    values[serial % DIM] = 1.0;
                    Unit::new(values)
                })
                .collect::<Result<Vec<_>>>()?;
            queue.commit(batch, vectors)?;
        }
        let cache = VectorCache::default();
        let index = index.with_cache(&cache);
        let mut action_values = vec![0.02; DIM];
        action_values[3] = 1.0;
        let action = Unit::new(action_values)?;
        let mut anchor_values = vec![0.03; DIM];
        anchor_values[5] = 1.0;
        let anchor = Unit::new(anchor_values)?;
        let mut matrix_scores = Scores::new();
        cache
            .score_goals(&index, Some(&action), Some(&anchor), &mut matrix_scores)
            .expect("resident matrix");
        let mut sql_scores = Scores::new();
        let mut stmt = db.prepare(
            "SELECT r.symbol,v.vector FROM code_ref r
             JOIN code_vector v ON v.id=r.input
             WHERE r.scope=(SELECT id FROM code_scope WHERE project=?1)
               AND r.symbol IS NOT NULL AND v.vector IS NOT NULL
             UNION ALL
             SELECT c.symbol,v.vector FROM code_ref r
             CROSS JOIN code_vector v ON v.id=r.input CROSS JOIN code_chunk c ON c.id=r.chunk
             WHERE r.scope=(SELECT id FROM code_scope WHERE project=?1)
               AND r.chunk IS NOT NULL AND v.vector IS NOT NULL",
        )?;
        let mut rows = stmt.query([root.to_str().unwrap()])?;
        while let Some(row) = rows.next()? {
            let blob = row.get_ref(1)?.as_blob()?;
            let candidate = sql_scores.entry(row.get(0)?).or_default();
            if let Some(score) = action.similarity(blob) {
                candidate.action = Some(candidate.action.unwrap_or(-1.).max(score));
            }
            if let Some(score) = anchor.similarity(blob) {
                candidate.anchor = Some(candidate.anchor.unwrap_or(-1.).max(score));
            }
        }
        assert!(!sql_scores.is_empty());
        assert_eq!(matrix_scores.len(), sql_scores.len());
        for (id, expected) in &sql_scores {
            let got = &matrix_scores[id];
            assert!((got.action.unwrap() - expected.action.unwrap()).abs() < 1e-5);
            assert!((got.anchor.unwrap() - expected.anchor.unwrap()).abs() < 1e-5);
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS local_models(id INTEGER PRIMARY KEY, settings TEXT NOT NULL)",
        )?;
        // The synthetic matrix belongs to the injected encoder. A running
        // model on the user's default port has a different namespace.
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))?
            .local_addr()?
            .port();
        memora_model::Settings {
            embedding: port,
            ..Default::default()
        }
        .save(&db)?;
        let encoder = |_: u16, text: &str| {
            let mut values = vec![0.02; DIM];
            values[text.len() % DIM] = 1.0;
            Unit::new(values)
        };
        let index = index.with_query_encoder(&encoder);
        let task = "保存逻辑在哪里实现数据库写入";
        let goal = super::super::first::Goal::parse(&super::super::Query::parse(task));
        assert!(goal.action.is_some());
        assert!(goal.anchor.is_none());
        let results = index.search(task, 8, true, &[])?;
        assert!(results.semantic);
        assert!(!results.offline);
        Ok(())
    }
}
