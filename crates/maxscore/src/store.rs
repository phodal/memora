//! Persist Tantivy-derived postings inside the same SQLite commit as FTS5.
//! A plain FTS5 writer still dirties shards, so readers never trust old data.
use crate::{aligned::Stats, block::Blocks, tokenize::Porter};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use tantivy::{
    Index, IndexWriter, TantivyDocument, doc,
    schema::{FAST, IndexRecordOption, Schema, TextFieldIndexing, TextOptions},
    tokenizer::PreTokenizedString,
};

// A shard bounds the cost of an edit. Its local document number fits in u16.
// Changing the mapping, tokenizer, weights or encoding requires a new format.
pub(super) const SHARD: i64 = 4096;
pub(super) const FORMAT: i64 = 1;
const TABLES: [(&str, &str); 2] = [
    ("code_symbol", "code_terms"),
    ("code_chunk", "code_passages"),
];

#[derive(Default, Debug)]
pub struct Refresh {
    pub shards: usize,
    pub documents: usize,
}

fn install(db: &Connection) -> Result<()> {
    db.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS code_max_meta(
            id INTEGER PRIMARY KEY CHECK(id=1), format INTEGER NOT NULL, revision BLOB NOT NULL);
        CREATE TABLE IF NOT EXISTS code_max_delta(
            kind INTEGER, part INTEGER, parent BLOB NOT NULL, revision BLOB NOT NULL,
            PRIMARY KEY(kind,part)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS code_max_dirty(
            kind INTEGER, part INTEGER, PRIMARY KEY(kind,part)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS code_max_rows(
            kind INTEGER, part INTEGER, data BLOB NOT NULL, PRIMARY KEY(kind,part)) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS code_max_terms(
            kind INTEGER, term BLOB, part INTEGER, data BLOB NOT NULL,
            PRIMARY KEY(kind,term,part)) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS code_max_by_part ON code_max_terms(kind,part);
        CREATE TRIGGER IF NOT EXISTS code_max_retire AFTER INSERT ON code_max_dirty BEGIN
            DELETE FROM code_max_terms WHERE kind=new.kind AND part=new.part;
            DELETE FROM code_max_rows WHERE kind=new.kind AND part=new.part;
        END;",
    )?;
    // The authoritative writer replaces symbols and chunks. Vector/graph
    // updates must not invalidate lexical data. Track old and new owners.
    for (kind, (owner, _)) in TABLES.iter().enumerate() {
        for (op, event, versions) in [
            ("insert", "INSERT", &["new"][..]),
            ("delete", "DELETE", &["old"][..]),
            ("update", "UPDATE OF id,fts", &["old", "new"][..]),
        ] {
            let mut sql = format!(
                "CREATE TRIGGER IF NOT EXISTS code_max_{owner}_{op}
                AFTER {event} ON {owner} BEGIN "
            );
            for version in versions {
                sql.push_str(&format!(
                    "INSERT INTO code_max_dirty VALUES({kind},
                    coalesce({version}.fts,{version}.id)/{SHARD}) ON CONFLICT DO NOTHING;"
                ));
            }
            sql.push_str("END;");
            db.execute_batch(&sql)?;
        }
    }
    Ok(())
}

pub fn refresh(tx: &Transaction<'_>) -> Result<Refresh> {
    install(tx)?;
    let format = tx
        .query_row("SELECT format FROM code_max_meta WHERE id=1", [], |r| {
            r.get::<_, i64>(0)
        })
        .optional()?;
    if format != Some(FORMAT) {
        tx.execute_batch(
            "DELETE FROM code_max_terms; DELETE FROM code_max_rows; DELETE FROM code_max_dirty;",
        )?;
        for (kind, (_, table)) in TABLES.iter().enumerate() {
            tx.execute(
                &format!(
                    "INSERT INTO code_max_dirty SELECT DISTINCT {kind},rowid/{SHARD} FROM {table}"
                ),
                [],
            )?;
        }
    }
    let parts = tx
        .prepare("SELECT kind,part FROM code_max_dirty ORDER BY kind,part")?
        .query_map([], |row| Ok((row.get::<_, u8>(0)?, row.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut report = Refresh::default();
    if parts.is_empty() && format == Some(FORMAT) {
        return Ok(report);
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    for chunk in parts.chunks(workers.max(1)) {
        let mut loaded = Vec::with_capacity(chunk.len());
        for &(kind, part) in chunk {
            let (_, table) = TABLES
                .get(usize::from(kind))
                .ok_or_else(|| anyhow::anyhow!("invalid corpus"))?;
            loaded.push((kind, part, load_shard(tx, table, part)?));
        }
        let built = if loaded.len() == 1 || workers == 1 {
            loaded
                .into_iter()
                .map(|(kind, part, docs)| {
                    let porter = Porter::new()?;
                    Ok((kind, part, build_shard(&porter, docs)?))
                })
                .collect::<Result<Vec<_>>>()?
        } else {
            std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(loaded.len());
                for (kind, part, docs) in loaded {
                    handles.push(scope.spawn(move || {
                        let porter = Porter::new()?;
                        Ok::<_, anyhow::Error>((kind, part, build_shard(&porter, docs)?))
                    }));
                }
                handles
                    .into_iter()
                    .map(|handle| {
                        handle
                            .join()
                            .map_err(|_| anyhow::anyhow!("MAXSCORE shard worker stopped"))?
                    })
                    .collect::<Result<Vec<_>>>()
            })?
        };
        for (kind, part, shard) in built {
            report.documents += persist_shard(tx, kind as i64, part, shard)?;
            report.shards += 1;
        }
    }
    // Only the immediately preceding generation can contribute unchanged
    // postings. Both random revisions must match, including across DB copies.
    tx.execute_batch("DELETE FROM code_max_delta;")?;
    let revision = tx.query_row("SELECT randomblob(16)", [], |r| r.get::<_, [u8; 16]>(0))?;
    if format == Some(FORMAT) {
        tx.execute(
            "INSERT INTO code_max_delta SELECT kind,part,revision,? FROM code_max_dirty
                    CROSS JOIN code_max_meta WHERE id=1",
            [revision],
        )?;
    }
    tx.execute_batch("DELETE FROM code_max_dirty;")?;
    tx.execute(
        "INSERT OR REPLACE INTO code_max_meta VALUES(1,?,?)",
        params![FORMAT, revision],
    )?;
    Ok(report)
}

struct ShardDoc {
    key: i64,
    symbol: String,
    path: String,
    body: String,
}

struct BuiltShard {
    metadata: Vec<u8>,
    terms: Vec<(Vec<u8>, Vec<u8>)>,
    documents: usize,
}

fn load_shard(db: &Connection, table: &str, part: i64) -> Result<Vec<ShardDoc>> {
    let lo = part
        .checked_mul(SHARD)
        .ok_or_else(|| anyhow::anyhow!("invalid partition"))?;
    let hi = lo
        .checked_add(SHARD - 1)
        .ok_or_else(|| anyhow::anyhow!("invalid partition"))?;
    let mut select = db.prepare(&format!(
        "SELECT rowid,symbol,path,body FROM {table}
        WHERE rowid BETWEEN ? AND ? ORDER BY rowid"
    ))?;
    let rows = select
        .query_map([lo, hi], |row| {
            Ok(ShardDoc {
                key: row.get(0)?,
                symbol: row.get(1)?,
                path: row.get(2)?,
                body: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn build_shard(porter: &Porter, docs: Vec<ShardDoc>) -> Result<BuiltShard> {
    if docs.is_empty() {
        return Ok(BuiltShard {
            metadata: Vec::new(),
            terms: Vec::new(),
            documents: 0,
        });
    }
    let mut schema = Schema::builder();
    let id = schema.add_u64_field("rowid", FAST);
    let length = schema.add_u64_field("length", FAST);
    let options = TextOptions::default().set_indexing_options(
        TextFieldIndexing::default().set_index_option(IndexRecordOption::WithFreqs),
    );
    let fields = ["symbol", "path", "body"].map(|n| schema.add_text_field(n, options.clone()));
    let index = Index::create_in_ram(schema.build());
    let mut writer: IndexWriter<TantivyDocument> = index.writer_with_num_threads(1, 32 << 20)?;
    let mut metadata = Vec::new();
    for doc in docs {
        let mut row = doc!(id=>u64::try_from(doc.key)?);
        let mut size = 0u32;
        for (i, text) in [doc.symbol, doc.path, doc.body].into_iter().enumerate() {
            let tokens = porter.tokens(&text, false)?;
            size += u32::try_from(tokens.len())?;
            row.add_pre_tokenized_text(fields[i], PreTokenizedString { text, tokens });
        }
        row.add_u64(length, size.into());
        writer.add_document(row)?;
        metadata.extend_from_slice(&doc.key.to_le_bytes());
        metadata.extend_from_slice(&size.to_le_bytes());
    }
    writer.commit()?;
    let segments = index.searchable_segment_ids()?;
    if segments.len() > 1 {
        writer.merge(&segments).wait()?;
    }
    writer.wait_merging_threads()?;
    let reader = index.reader()?;
    let searcher = reader.searcher();
    ensure!(
        searcher.segment_readers().len() == 1,
        "expected one segment"
    );
    let stats = Stats::load(searcher.segment_reader(0), &fields)?;
    // A segment merge can reorder documents. Translate back to the sorted
    // SQLite row order before writing local ordinals.
    let ids = metadata
        .as_chunks::<12>()
        .0
        .iter()
        .map(|r| i64::from_le_bytes(r[..8].try_into().unwrap()))
        .collect::<Vec<_>>();
    ensure!(
        ids.len() == stats.rows.len() && ids.len() <= SHARD as usize,
        "shard row count mismatch"
    );
    let ordinal = stats
        .rows
        .iter()
        .map(|(id, _)| {
            ids.binary_search(id)
                .map(|i| i as u16)
                .map_err(|_| anyhow::anyhow!("missing row"))
        })
        .collect::<Result<Vec<_>>>()?;
    let mut terms = Vec::new();
    let mut pairs = Vec::new();
    let mut data = Vec::new();
    Blocks::visit(&stats, |term, docs, freq| {
        pairs.clear();
        pairs.extend(
            docs.iter()
                .map(|&d| (ordinal[d as usize], freq[d as usize])),
        );
        pairs.sort_unstable();
        data.clear();
        for (ord, tf) in &pairs {
            data.extend_from_slice(&ord.to_le_bytes());
            data.extend_from_slice(&tf.to_le_bytes());
        }
        terms.push((term, data.clone()));
        Ok(())
    })?;
    Ok(BuiltShard {
        documents: ids.len(),
        metadata,
        terms,
    })
}

fn persist_shard(db: &Connection, kind: i64, part: i64, shard: BuiltShard) -> Result<usize> {
    for name in ["code_max_terms", "code_max_rows"] {
        db.execute(
            &format!("DELETE FROM {name} WHERE kind=? AND part=?"),
            [kind, part],
        )?;
    }
    if shard.documents == 0 {
        return Ok(0);
    }
    db.execute(
        "INSERT INTO code_max_rows VALUES(?,?,?)",
        params![kind, part, shard.metadata],
    )?;
    let mut insert = db.prepare_cached("INSERT INTO code_max_terms VALUES(?,?,?,?)")?;
    for (term, data) in shard.terms {
        insert.execute(params![kind, term, part, data])?;
    }
    Ok(shard.documents)
}
