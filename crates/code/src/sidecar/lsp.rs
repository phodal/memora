//! Best-effort LSP definition lookup for unresolved Rust, TypeScript and Go calls.
//! A missing binary, handshake failure or timeout leaves the Tree-sitter graph unchanged.
use super::symbol_at;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const BUDGET: Duration = Duration::from_millis(1500);
const CALL_LIMIT: usize = 32;

pub fn enrich(db: &Connection, project: &str, root: &Path) -> Result<usize> {
    let started = Instant::now();
    let mut unresolved = db.prepare(
        "SELECT c.caller,c.line,c.col,f.path FROM code_call c
         JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND c.target IS NULL
         ORDER BY c.caller,c.line LIMIT ?2",
    )?;
    let rows = unresolved
        .query_map(params![project, CALL_LIMIT as i64], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(unresolved);
    let mut linked = 0usize;
    let mut sessions = std::collections::HashMap::<&'static str, Session>::new();
    for (caller, line, col, path) in rows {
        if started.elapsed() > BUDGET {
            break;
        }
        let Some((bin, language)) = server_for(&path) else {
            continue;
        };
        if which(bin).is_none() {
            continue;
        }
        let session = match sessions.entry(bin) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                match Session::start(bin, language, root) {
                    Ok(session) => entry.insert(session),
                    Err(_) => continue,
                }
            }
        };
        let Ok(Some((target_path, target_line))) =
            session.definition(root, &path, line, col, started)
        else {
            continue;
        };
        let Some(target) = symbol_at(db, project, &target_path, target_line)? else {
            continue;
        };
        linked += db.execute(
            "UPDATE code_call SET target=?1, resolution='lsp', confidence=0.95
             WHERE caller=?2 AND line=?3 AND target IS NULL",
            params![target, caller, line],
        )?;
    }
    Ok(linked)
}

fn server_for(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match Path::new(path).extension()?.to_str()? {
        "rs" => ("rust-analyzer", "rust"),
        "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs" | "jsx" => {
            ("typescript-language-server", "typescript")
        }
        "go" => ("gopls", "go"),
        _ => return None,
    })
}

fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let candidate = dir.join(bin);
        candidate.is_file().then_some(candidate)
    })
}

struct Session {
    child: Child,
    stdout: BufReader<std::process::ChildStdout>,
    next_id: i64,
}

impl Session {
    fn start(bin: &str, language: &str, root: &Path) -> Result<Self> {
        let mut command = Command::new(bin);
        if bin == "typescript-language-server" {
            command.arg("--stdio");
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("spawn {bin}"))?;
        let stdout = child.stdout.take().context("lsp stdout")?;
        let mut session = Self {
            child,
            stdout: BufReader::new(stdout),
            next_id: 1,
        };
        let root_uri = url::Url::from_directory_path(root)
            .map_err(|_| anyhow::anyhow!("project path is not absolute"))?;
        session.request(
            "initialize",
            json!({
                "processId": std::process::id(),
                "rootUri": root_uri.as_str(),
                "capabilities": {},
                "initializationOptions": { "language": language }
            }),
        )?;
        session.notify("initialized", json!({}))?;
        Ok(session)
    }

    fn definition(
        &mut self,
        root: &Path,
        path: &str,
        line: i64,
        col: i64,
        started: Instant,
    ) -> Result<Option<(String, i64)>> {
        if started.elapsed() > BUDGET {
            return Ok(None);
        }
        let file = root.join(path);
        let uri = url::Url::from_file_path(&file)
            .map_err(|_| anyhow::anyhow!("source path is not absolute"))?;
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        self.notify(
            "textDocument/didOpen",
            json!({
                "textDocument": {
                    "uri": uri.as_str(),
                    "languageId": server_for(path).map(|(_, lang)| lang).unwrap_or("plaintext"),
                    "version": 1,
                    "text": text
                }
            }),
        )?;
        let result = self.request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri.as_str() },
                "position": { "line": (line - 1).max(0), "character": col.max(0) }
            }),
        )?;
        Ok(parse_location(root, &result))
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        let deadline = Instant::now() + Duration::from_millis(400);
        loop {
            if Instant::now() > deadline {
                bail!("lsp timeout");
            }
            let message = self.read()?;
            if message.get("id").and_then(Value::as_i64) == Some(id) {
                if let Some(error) = message.get("error") {
                    bail!("lsp error {error}");
                }
                return Ok(message.get("result").cloned().unwrap_or(Value::Null));
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write(&json!({"jsonrpc":"2.0","method":method,"params":params}))
    }

    fn write(&mut self, value: &Value) -> Result<()> {
        let body = serde_json::to_vec(value)?;
        let stdin = self.child.stdin.as_mut().context("lsp stdin")?;
        write!(stdin, "Content-Length: {}\r\n\r\n", body.len())?;
        stdin.write_all(&body)?;
        stdin.flush()?;
        Ok(())
    }

    fn read(&mut self) -> Result<Value> {
        let mut length = None;
        loop {
            let mut line = String::new();
            if self.stdout.read_line(&mut line)? == 0 {
                bail!("lsp closed");
            }
            if line == "\r\n" || line == "\n" {
                break;
            }
            if let Some(value) = line.strip_prefix("Content-Length:") {
                length = Some(value.trim().parse::<usize>()?);
            }
        }
        let length = length.context("missing Content-Length")?;
        let mut body = vec![0; length];
        self.stdout.read_exact(&mut body)?;
        Ok(serde_json::from_slice(&body)?)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn parse_location(root: &Path, value: &Value) -> Option<(String, i64)> {
    let item = if value.is_array() {
        value.get(0)?
    } else {
        value
    };
    let uri = item
        .get("uri")
        .or_else(|| item.get("targetUri"))
        .and_then(Value::as_str)?;
    let range = item
        .get("range")
        .or_else(|| item.get("targetSelectionRange"))
        .or_else(|| item.get("targetRange"))?;
    let line = range.get("start")?.get("line")?.as_i64()? + 1;
    let path = url::Url::parse(uri).ok()?.to_file_path().ok()?;
    let relative = path
        .strip_prefix(root)
        .ok()?
        .to_string_lossy()
        .replace('\\', "/");
    Some((relative, line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_language_servers_do_not_fail_enrichment() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        let linked = enrich(&db, "/no/such/project", Path::new("/no/such/project"))?;
        assert_eq!(linked, 0);
        Ok(())
    }
}
