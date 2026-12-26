//! A quoted FTS5 trigram phrase requires successive offsets. Verify it in
//! the raw identifier or body before giving a bounded boost. Avoid turning
//! a natural-language request into dozens of independent substring votes.
use super::{CodeIndex, Scores};
use anyhow::Result;
use rusqlite::params;
use std::collections::HashMap;

impl CodeIndex<'_> {
    pub(super) fn substrings(&self, task: &str, scores: &mut Scores) -> Result<()> {
        let quoted = task.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
        let key = quoted.unwrap_or(task);
        if key.len() > 192
            || key.chars().take(3).count() < 3
            || key.contains('\0')
            || (quoted.is_none() && key.contains(char::is_whitespace))
            || scores.values().any(|c| c.exact)
            || !self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='code_names3')",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Ok(());
        }
        let phrase = format!("\"{}\"", key.replace('"', "\"\""));
        let args = params![phrase, key, self.project];
        let lookup = self.document_lookup()?;
        let mut names = self.db.prepare_cached(self.name_sql(lookup))?;
        let mut rows = names.query(args)?;
        let mut count = 0;
        while let Some(r) = rows.next()? {
            let c = scores.entry(r.get(0)?).or_default();
            c.identifier = Some(r.get(1)?);
            c.identifier_score = 1.5 / (1. + count as f32 / 12.);
            count += 1;
        }
        // A partial identifier already has direct definition evidence.
        // Quoted input explicitly asks for raw text as well.
        if count > 0 && quoted.is_none() {
            return Ok(());
        }
        let key_bytes = key.as_bytes();
        if key_bytes.len() < 8 && quoted.is_none() {
            return Ok(());
        }
        let short = key_bytes.len() < 8;
        let mut files = Vec::new();
        {
            let mut docs = self.db.prepare_cached(
                "SELECT f.id,r.blob,p.postings FROM code_file f CROSS JOIN code_blob_ref r ON r.file=f.id
                LEFT JOIN code_positions p ON p.blob=r.blob WHERE f.project=? ORDER BY f.path",
            )?;
            let mut rows = docs.query([self.project])?;
            while let Some(file) = rows.next()? {
                files.push((
                    file.get::<_, i64>(0)?,
                    file.get::<_, i64>(1)?,
                    file.get_ref(2)?.as_blob_or_null()?.map(|b| b.to_vec()),
                ));
            }
        }
        let trigram_ready = !short
            && self
                .db
                .prepare_cached("SELECT 1 FROM sqlite_master WHERE name='code_trigram_ref'")?
                .exists([])?;
        let mut segments = HashMap::<i64, Vec<(u32, Vec<u8>)>>::new();
        if trigram_ready {
            let mut stmt = self.db.prepare_cached(
                "SELECT r.blob,r.base,t.postings FROM code_trigram_ref r
                 JOIN code_trigram t ON t.id=r.segment
                 WHERE r.blob IN (
                   SELECT b.blob FROM code_file f
                   JOIN code_blob_ref b ON b.file=f.id
                   WHERE f.project=?
                 )",
            )?;
            let mut rows = stmt.query([self.project])?;
            while let Some(row) = rows.next()? {
                segments
                    .entry(row.get(0)?)
                    .or_default()
                    .push((row.get::<_, u32>(1)?, row.get_ref(2)?.as_blob()?.to_vec()));
            }
        }
        let mut passages = self.db.prepare_cached(
            "SELECT c.symbol,c.id,c.body FROM code_symbol s CROSS JOIN code_chunk c ON c.symbol=s.id
             WHERE s.file=? ORDER BY s.id,c.id",
        )?;
        let mut count = 0;
        for (file, blob, legacy) in files {
            let mut candidates = Default::default();
            if !short {
                if let Some(old) = legacy.as_deref() {
                    candidates = crate::trigram::legacy(old, key_bytes);
                } else if let Some(blocks) = segments.get(&blob) {
                    for (base, postings) in blocks {
                        crate::trigram::append(
                            &mut candidates,
                            *base as usize,
                            postings,
                            key_bytes,
                        );
                    }
                }
            }
            if !short && candidates.is_empty() {
                continue;
            }
            let mut rows = passages.query([file])?;
            let mut ordinal = 0;
            while let Some(row) = rows.next()? {
                let positions = candidates.get(&ordinal);
                ordinal += 1;
                if !short && positions.is_none() {
                    continue;
                }
                let body = row.get_ref(2)?.as_str()?.as_bytes();
                let verified = match positions {
                    Some(offsets) => offsets.iter().any(|&p| {
                        body.get(p..p + key_bytes.len())
                            .is_some_and(|b| b.eq_ignore_ascii_case(key_bytes))
                    }),
                    None => body
                        .windows(key_bytes.len())
                        .any(|b| b.eq_ignore_ascii_case(key_bytes)),
                };
                if verified {
                    let c = scores.entry(row.get(0)?).or_default();
                    if c.literal == 0 {
                        c.literal = 1;
                        c.lexical_chunk = Some(row.get(1)?);
                    }
                    count += 1;
                    if count == 128 {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }
}
