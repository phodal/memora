//! Path-independent parse products. Hash the actual working bytes as a Git
//! blob, never trust the staged object for a modified or filtered file.
use crate::tree::ParsedFile;
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashMap, path::Path, sync::OnceLock};

pub(crate) fn version() -> [u8; 32] {
    static VERSION: OnceLock<[u8; 32]> = OnceLock::new();
    *VERSION.get_or_init(|| {
        let mut h = blake3::Hasher::new();
        h.update(b"memora-git-blob-v3");
        for src in [
            include_str!("parse.rs"),
            include_str!("parse/behavior.rs"),
            include_str!("parse/value_flow.rs"),
            include_str!("parse/value_flow/projection.rs"),
            include_str!("parse/http.rs"),
            include_str!("parse/types.rs"),
            include_str!("parse/rust_fields.rs"),
            include_str!("parse/rust_assertions.rs"),
            include_str!("parse/shadow.rs"),
            include_str!("parse/facts.rs"),
            include_str!("graph.rs")
                .split_once("\nstruct Definition {")
                .unwrap()
                .0,
            include_str!("trigram.rs"),
            include_str!("chunk.rs"),
            include_str!("imports.rs"),
            include_str!("lang/mod.rs"),
            include_str!("lang/walk.rs"),
            include_str!("lang/semantic.rs"),
            include_str!("lang/script_fields.rs"),
            include_str!("lang/script_tests.rs"),
            include_str!("go.rs"),
            include_str!("lang/go.rs"),
            include_str!("lang/go/fields.rs"),
            include_str!("lang/java.rs"),
            include_str!("lang/jvm.rs"),
            include_str!("lang/jvm/index.rs"),
            include_str!("lang/kotlin.rs"),
            include_str!("lang/c.rs"),
            include_str!("lang/cpp.rs"),
            include_str!("lang/csharp.rs"),
            include_str!("lang/php.rs"),
            include_str!("lang/python.rs"),
            include_str!("lang/qualified.rs"),
            include_str!("lang/shell.rs"),
            include_str!("lang/ruby.rs"),
            include_str!("lang/lua.rs"),
            include_str!("lang/perl.rs"),
            include_str!("lang/swift.rs"),
            include_str!("lang/scala.rs"),
            include_str!("lang/dart.rs"),
            include_str!("lang/dart/libraries.rs"),
            include_str!("lang/zig.rs"),
            include_str!("lang/clojure.rs"),
            include_str!("lang/r.rs"),
            include_str!("lang/objc.rs"),
            include_str!("lang/haskell.rs"),
            include_str!("lang/beam.rs"),
            include_str!("lang/beam/elixir.rs"),
            include_str!("lang/beam/erlang.rs"),
            include_str!("lang/ocaml.rs"),
            include_str!("lang/julia.rs"),
            include_str!("lang/fsharp.rs"),
            include_str!("lang/sql.rs"),
            include_str!("lang/cobol.rs"),
            include_str!("lang/cue.rs"),
            include_str!("lang/graphql.rs"),
            include_str!("lang/groovy.rs"),
            include_str!("lang/proto.rs"),
            include_str!("relations.rs")
                .split_once("\nfn declared_field(")
                .unwrap()
                .0,
            include_str!("similarity.rs")
                .split_once("\npub(crate) fn pairs(")
                .unwrap()
                .0,
            include_str!("resources.rs"),
            include_str!("resources/hcl.rs"),
            include_str!("resources/yaml_sections.rs"),
            include_str!("../../memory/src/domain.rs"),
        ] {
            h.update(src.as_bytes());
        }
        for package in include_str!("../../../Cargo.lock")
            .split("[[package]]")
            .filter(|p| {
                let trimmed = p.trim_start();
                trimmed.starts_with("name = \"tree-sitter")
                    || trimmed.starts_with("name = \"arborium-cobol\"")
                    || trimmed.starts_with("name = \"rscue-")
                    || trimmed.starts_with("name = \"ts-parser-perl\"")
                    || trimmed.starts_with("name = \"dekobon-tree-sitter-groovy\"")
            })
        {
            h.update(package.as_bytes());
        }
        let fingerprint = *h.finalize().as_bytes();
        // The v2 hash also covered link-only code. These are the exact parser
        // inputs used by the last v2 format, so its immutable blobs remain
        // eligible without a needless re-extraction. Further parser changes
        // produce a distinct fingerprint. Link caches have their own version.
        const V2_PARSER_INPUTS: [u8; 32] = [
            0x3e, 0xb4, 0x70, 0x58, 0x19, 0x0d, 0x0c, 0xb7, 0x5c, 0x59, 0x78, 0x40, 0x22, 0xe0,
            0xc9, 0x5e, 0xab, 0x93, 0x89, 0x1b, 0x09, 0xe6, 0x6b, 0xb5, 0xb7, 0xae, 0x69, 0x7a,
            0x37, 0xe7, 0x21, 0xff,
        ];
        const V2_PARSE_VERSION: [u8; 32] = [
            0x99, 0xbe, 0x7c, 0x1d, 0xda, 0x79, 0x9b, 0x73, 0x24, 0x68, 0xd5, 0x9d, 0xdd, 0xfb,
            0x87, 0x74, 0xe0, 0x3f, 0x59, 0xc2, 0xb6, 0x39, 0x35, 0xde, 0xcc, 0xd6, 0x7e, 0xa3,
            0x24, 0x8e, 0x59, 0x4a,
        ];
        if fingerprint == V2_PARSER_INPUTS {
            V2_PARSE_VERSION
        } else {
            fingerprint
        }
    })
}

#[derive(Hash, Eq, PartialEq)]
pub(crate) struct Key {
    oid: [u8; 20],
    grammar: String,
    digest: String,
}
impl Key {
    pub fn new(path: &str, src: &str, digest: String) -> Self {
        let mut hash = sha1_smol::Sha1::new();
        hash.update(format!("blob {}\0", src.len()).as_bytes());
        hash.update(src.as_bytes());
        let grammar = crate::resources::cache_kind(Path::new(path))
            .map(str::to_owned)
            .or_else(|| {
                crate::lang::Family::shell(Path::new(path))
                    .map(|_| crate::identity::language(path).to_owned())
            })
            .unwrap_or_else(|| {
                let extension = Path::new(path)
                    .extension()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                match extension.as_str() {
                    "js" | "jsx" | "mjs" | "cjs" => "js".into(),
                    "ts" | "mts" | "cts" => "ts".into(),
                    "kt" | "kts" => "kt".into(),
                    "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" => "cpp".into(),
                    "sql" | "ddl" | "dml" => "sql".into(),
                    "cob" | "cbl" | "cpy" | "cobol" => "cobol".into(),
                    "graphql" | "gql" => "graphql".into(),
                    other => other.to_owned(),
                }
            });
        Self {
            oid: hash.digest().bytes(),
            grammar,
            digest,
        }
    }
}
pub(crate) struct Cache(HashMap<Key, i64>);

/// Look up a parse product without relying on a file binding or a previously
/// observed row ID. Revision readers can race with a live index refresh, so
/// match every immutable cache-key field in a single query.
pub(crate) fn load_exact_payload(
    db: &Connection,
    repository: &[u8; 32],
    path: &str,
    source: &str,
) -> Result<Option<ExactPayload>> {
    let key = Key::new(path, source, crate::digest(source));
    let payload: Option<Vec<u8>> = db
        .prepare_cached(
            "SELECT payload FROM code_blob
             WHERE repository=? AND version=? AND oid=? AND grammar=? AND digest=?",
        )?
        .query_row(
            params![repository, version(), key.oid, key.grammar, key.digest],
            |row| row.get(0),
        )
        .optional()?;
    Ok(payload.map(|bytes| ExactPayload {
        bytes,
        digest: key.digest,
    }))
}

/// Immutable matching bytes can be decoded off the SQLite thread. Keep the
/// expected digest with them so a damaged payload can never become a hit.
pub(crate) struct ExactPayload {
    bytes: Vec<u8>,
    digest: String,
}

impl ExactPayload {
    pub(crate) fn len(&self) -> usize {
        self.bytes.len()
    }

    pub(crate) fn decode(&self) -> Result<ParsedFile> {
        let parsed: ParsedFile = serde_json::from_slice(&self.bytes)?;
        ensure!(parsed.digest == self.digest, "invalid parse cache");
        Ok(parsed)
    }
}

#[cfg(test)]
pub(crate) fn load_exact(
    db: &Connection,
    repository: &[u8; 32],
    path: &str,
    source: &str,
) -> Result<Option<ParsedFile>> {
    load_exact_payload(db, repository, path, source)?
        .map(|payload| payload.decode())
        .transpose()
}

impl Cache {
    // Only keys cross worker threads. The single transaction owner loads
    // one matched payload at a time and rebuilds path-dependent rows.
    pub fn open(db: &Connection, repository: &[u8; 32]) -> Result<Self> {
        let mut stmt = db.prepare(
            "SELECT oid,grammar,digest,id FROM code_blob WHERE repository=? AND version=?",
        )?;
        let entries = stmt
            .query_map(params![repository, version()], |r| {
                Ok((
                    Key {
                        oid: r.get(0)?,
                        grammar: r.get(1)?,
                        digest: r.get(2)?,
                    },
                    r.get(3)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Self(entries))
    }
    pub fn lookup(&self, key: &Key) -> Option<i64> {
        self.0.get(key).copied()
    }

    /// Rebind a changed file when its complete extraction, including source
    /// spans and searchable text, is identical. The refresh transaction owns
    /// both updates so the file digest and blob reference advance together.
    pub fn rebind_equivalent(
        db: &Connection,
        project: &str,
        path: &str,
        blob: i64,
        digest: &str,
    ) -> Result<bool> {
        let file: Option<i64> = db
            .prepare_cached(
                "SELECT f.id FROM code_file f
                 JOIN code_blob_ref r ON r.file=f.id
                 JOIN code_blob old ON old.id=r.blob
                 JOIN code_blob new ON new.id=?3 AND new.repository=old.repository
                   AND new.version=old.version AND new.grammar=old.grammar
                 WHERE f.project=?1 AND f.path=?2 AND f.digest=old.digest
                 AND CASE WHEN json_valid(CAST(old.payload AS TEXT))
                          THEN json_remove(CAST(old.payload AS TEXT),'$.digest')
                             = json_remove(CAST(new.payload AS TEXT),'$.digest')
                          ELSE 0 END",
            )?
            .query_row(params![project, path, blob], |row| row.get(0))
            .optional()?;
        let Some(file) = file else {
            return Ok(false);
        };
        Self::rebind(db, file, blob, digest)?;
        Ok(true)
    }

    pub(super) fn rebind(db: &Connection, file: i64, blob: i64, digest: &str) -> Result<()> {
        db.execute(
            "UPDATE code_file SET digest=? WHERE id=?",
            params![digest, file],
        )?;
        db.execute(
            "UPDATE code_blob_ref SET blob=? WHERE file=?",
            params![blob, file],
        )?;
        Ok(())
    }

    pub fn load(db: &Connection, id: i64) -> Result<ParsedFile> {
        let (digest, payload): (String, Vec<u8>) = db.query_row(
            "SELECT digest,payload FROM code_blob WHERE id=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let parsed: ParsedFile = serde_json::from_slice(&payload)?;
        ensure!(parsed.digest == digest, "invalid parse cache");
        Ok(parsed)
    }
    pub fn store_prepared(
        db: &Connection,
        repository: &[u8; 32],
        key: Key,
        payload: Vec<u8>,
        segments: &[crate::trigram::PreparedSegment],
    ) -> Result<i64> {
        let mut stmt=db.prepare_cached("INSERT OR IGNORE INTO code_blob(repository,version,oid,grammar,digest,payload) VALUES(?,?,?,?,?,?)")?;
        if stmt.execute(params![
            repository,
            version(),
            key.oid,
            key.grammar,
            key.digest,
            payload
        ])? == 1
        {
            let row = db.last_insert_rowid();
            crate::trigram::store_prepared(db, row, segments)?;
            return Ok(row);
        }
        Ok(db.query_row("SELECT id FROM code_blob WHERE repository=? AND version=? AND oid=? AND grammar=? AND digest=?",params![repository,version(),key.oid,key.grammar,key.digest],|r|r.get(0))?)
    }
}
