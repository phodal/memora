//! Sparse positional postings over the redacted chunk bytes of a Git blob.
//! Sample every sixth byte. Any eight-byte substring contains a complete
//! sampled trigram, so probing all six alignments cannot miss such a match.
//! Pack a 24-bit trigram, 6-bit block-local chunk ordinal and 10-bit sample
//! number into five bytes. At most 4,400 UTF-8 bytes fit in a chunk.
//! Content-defined boundaries let later blocks survive insertions above them.
use crate::tree::ParsedFile;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::BTreeMap;

const STRIDE: usize = 6;
const BLOCK: usize = 64;
const SAMPLE_BITS: usize = 10;
type Candidates = BTreeMap<usize, Vec<usize>>;

fn prefix(bytes: &[u8]) -> [u8; 3] {
    [bytes[0], bytes[1], bytes[2]].map(|b| b.to_ascii_lowercase())
}

fn pack(bodies: &[&str]) -> Result<Vec<u8>> {
    ensure!(bodies.len() <= BLOCK, "trigram block overflow");
    let mut entries = Vec::new();
    for (local, body) in bodies.iter().enumerate() {
        ensure!(body.len() <= STRIDE << SAMPLE_BITS, "oversized code chunk");
        for (sample, bytes) in body.as_bytes().windows(3).step_by(STRIDE).enumerate() {
            let [a, b, c] = prefix(bytes);
            let [hi, lo] = (((local << SAMPLE_BITS) | sample) as u16).to_be_bytes();
            entries.push([a, b, c, hi, lo]);
        }
    }
    entries.sort_unstable();
    Ok(entries.into_flattened())
}

pub(crate) struct PreparedSegment {
    pub key: [u8; 32],
    pub base: usize,
    pub postings: Vec<u8>,
}

pub(crate) fn prepare(repository: &[u8; 32], parsed: &ParsedFile) -> Result<Vec<PreparedSegment>> {
    let mut segments = Vec::new();
    let mut block = Vec::with_capacity(BLOCK);
    let mut base = 0;
    let mut chunks = parsed.symbols.iter().flat_map(|s| &s.chunks).peekable();
    while let Some(chunk) = chunks.next() {
        block.push(chunk.body.as_str());
        if block.len() < BLOCK
            && chunks.peek().is_some()
            && blake3::hash(chunk.body.as_bytes()).as_bytes()[0] & 15 != 0
        {
            continue;
        }
        let mut hash = blake3::Hasher::new_keyed(repository);
        hash.update(b"code-trigram-stride6-v1");
        for body in &block {
            hash.update(&(body.len() as u64).to_le_bytes());
            hash.update(body.as_bytes());
        }
        segments.push(PreparedSegment {
            key: *hash.finalize().as_bytes(),
            base,
            postings: pack(&block)?,
        });
        base += block.len();
        block.clear();
    }
    Ok(segments)
}

pub(crate) fn store_prepared(
    db: &Connection,
    blob: i64,
    segments: &[PreparedSegment],
) -> Result<()> {
    for segment in segments {
        let id = match db
            .prepare_cached("SELECT id FROM code_trigram WHERE key=?")?
            .query_row([segment.key], |r| r.get::<_, i64>(0))
            .optional()?
        {
            Some(id) => id,
            None => {
                db.prepare_cached("INSERT INTO code_trigram(key,postings) VALUES(?,?)")?
                    .execute(params![segment.key, segment.postings])?;
                db.last_insert_rowid()
            }
        };
        db.prepare_cached("INSERT INTO code_trigram_ref(blob,base,segment) VALUES(?,?,?)")?
            .execute(params![blob, segment.base as i64, id])?;
    }
    Ok(())
}

pub(crate) fn append(found: &mut Candidates, base: usize, data: &[u8], key: &[u8]) {
    let entries = data.as_chunks::<5>().0;
    for (shift, bytes) in key.windows(3).take(STRIDE).enumerate() {
        let trigram = prefix(bytes);
        let offset = entries.partition_point(|x| x[..3] < trigram[..]);
        for entry in &entries[offset..] {
            if entry[..3] != trigram {
                break;
            }
            let coord = u16::from_be_bytes([entry[3], entry[4]]) as usize;
            let pos = (coord & ((1 << SAMPLE_BITS) - 1)) * STRIDE;
            if pos >= shift {
                found
                    .entry(base + (coord >> SAMPLE_BITS))
                    .or_default()
                    .push(pos - shift);
            }
        }
    }
}

// Before a project is refreshed its previous 8-byte postings remain readable.
pub(crate) fn legacy(data: &[u8], key: &[u8]) -> BTreeMap<usize, Vec<usize>> {
    let mut found = BTreeMap::<usize, Vec<usize>>::new();
    let entries = data.as_chunks::<8>().0;
    for (shift, bytes) in key.windows(3).take(STRIDE).enumerate() {
        let mut start = [0; 8];
        start[..3].copy_from_slice(&prefix(bytes));
        let offset = entries.partition_point(|x| *x < start);
        for entry in &entries[offset..] {
            if entry[..3] != start[..3] {
                break;
            }
            let value = u64::from_be_bytes(*entry);
            let pos = (value & 0xffff) as usize;
            let ordinal = ((value >> 16) & 0xffffff) as usize;
            if pos >= shift {
                found.entry(ordinal).or_default().push(pos - shift)
            }
        }
    }
    found
}

#[test]
fn all_phases_and_unicode_use_byte_positions() {
    for phase in 0..STRIDE {
        let body = format!("{}你好SpecialValue", "x".repeat(phase));
        let (symbols, imports, impls) = crate::parse::extract_path(
            std::path::Path::new("a.rs"),
            &format!("fn demo() {{ let s=\"{body}\"; }}"),
        )
        .unwrap();
        let parsed = ParsedFile {
            symbols,
            imports,
            impls,
            package: None,
            digest: String::new(),
        };

        let raw = &parsed.symbols[0].chunks[0].body;
        let data = pack(&[raw]).unwrap();
        for text in ["你好Special", "SpecialV", "cialValu"] {
            let mut found = Candidates::new();
            append(&mut found, 123, &data, text.as_bytes());
            assert!(found[&123].contains(&raw.find(text).unwrap()));
        }
    }
}

#[test]
fn last_ordinal_and_long_unicode_chunk_do_not_truncate() {
    let text = "🦀".repeat(1090) + "MiXeDCase";
    let mut block = vec![""; BLOCK];
    block[BLOCK - 1] = &text;
    let data = pack(&block).unwrap();
    let mut found = Candidates::new();
    append(&mut found, 77, &data, b"mixedcase");
    assert_eq!(found[&(77 + BLOCK - 1)], [4360]);
    assert_eq!(data.len(), 5 * ((text.len() - 2).div_ceil(STRIDE)));
}
