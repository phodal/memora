//! Best-effort LSP definition lookup for unresolved Rust, TypeScript and Go calls.
//! A missing binary, handshake failure or timeout leaves the Tree-sitter graph unchanged.
use super::symbol_at;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

const BUDGET: Duration = Duration::from_millis(1500);
const REQUEST: Duration = Duration::from_millis(400);
const CALL_LIMIT: usize = 32;
const MAX_MESSAGE: usize = 8 << 20;

pub fn enrich(db: &Connection, project: &str, root: &Path) -> Result<usize> {
    let started = Instant::now();
    let mut unresolved = db.prepare(
        "SELECT c.caller,c.line,c.col,f.path FROM code_call c
         JOIN code_symbol s ON s.id=c.caller JOIN code_file f ON f.id=s.file
         WHERE f.project=? AND c.target IS NULL
         ORDER BY c.caller,c.line,c.col LIMIT ?2",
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
    let mut failed = HashSet::<&'static str>::new();
    for (caller, line, col, path) in rows {
        if started.elapsed() > BUDGET {
            break;
        }
        let Some((bin, language)) = server_for(&path) else {
            continue;
        };
        if failed.contains(bin) || which(bin).is_none() {
            continue;
        }
        if !sessions.contains_key(bin) {
            match Session::start(bin, language, root) {
                Ok(session) => {
                    sessions.insert(bin, session);
                }
                Err(_) => {
                    failed.insert(bin);
                    continue;
                }
            }
        }
        let session = sessions.get_mut(bin).expect("session inserted");
        let Ok(Some((target_path, target_line))) =
            session.definition(root, &path, line, col, started)
        else {
            if session.timed_out {
                failed.insert(bin);
                sessions.remove(bin);
            }
            continue;
        };
        let Some(target) = symbol_at(db, project, &target_path, target_line)? else {
            continue;
        };
        linked += db.execute(
            "UPDATE code_call SET target=?1, resolution='lsp', confidence=0.95
             WHERE caller=?2 AND line=?3 AND col=?4 AND target IS NULL",
            params![target, caller, line, col],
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

fn utf16_character(text: &str, line: i64, byte_col: i64) -> i64 {
    let Some(row) = text.lines().nth((line - 1).max(0) as usize) else {
        return (byte_col - 1).max(0);
    };
    let byte = (byte_col - 1).max(0) as usize;
    let end = byte.min(row.len());
    let prefix = match row.get(..end) {
        Some(prefix) => prefix,
        None => row,
    };
    prefix.encode_utf16().count() as i64
}

struct Session {
    child: Child,
    stdin: ChildStdin,
    inbox: Receiver<Result<Value>>,
    next_id: i64,
    timed_out: bool,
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
        let stdin = child.stdin.take().context("lsp stdin")?;
        let stdout = child.stdout.take().context("lsp stdout")?;
        let (tx, inbox) = mpsc::channel();
        thread::Builder::new()
            .name(format!("memora-lsp-{bin}"))
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                loop {
                    match read_message(&mut reader) {
                        Ok(value) => {
                            if tx.send(Ok(value)).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = tx.send(Err(error));
                            break;
                        }
                    }
                }
            })?;
        let mut session = Self {
            child,
            stdin,
            inbox,
            next_id: 1,
            timed_out: false,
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
            Instant::now() + REQUEST,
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
        let deadline = (started + BUDGET).min(Instant::now() + REQUEST);
        let result = self.request(
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri.as_str() },
                "position": {
                    "line": (line - 1).max(0),
                    "character": utf16_character(&text, line, col)
                }
            }),
            deadline,
        )?;
        Ok(parse_location(root, &result))
    }

    fn request(&mut self, method: &str, params: Value, deadline: Instant) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.write(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))?;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.timed_out = true;
                let _ = self.child.kill();
                bail!("lsp timeout");
            }
            match self.inbox.recv_timeout(remaining) {
                Ok(Ok(message)) => {
                    if message.get("id").and_then(Value::as_i64) == Some(id) {
                        if let Some(error) = message.get("error") {
                            bail!("lsp error {error}");
                        }
                        return Ok(message.get("result").cloned().unwrap_or(Value::Null));
                    }
                }
                Ok(Err(error)) => return Err(error),
                Err(_) => {
                    self.timed_out = true;
                    let _ = self.child.kill();
                    bail!("lsp timeout");
                }
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.write(&json!({"jsonrpc":"2.0","method":method,"params":params}))
    }

    fn write(&mut self, value: &Value) -> Result<()> {
        let body = serde_json::to_vec(value)?;
        write!(self.stdin, "Content-Length: {}\r\n\r\n", body.len())?;
        self.stdin.write_all(&body)?;
        self.stdin.flush()?;
        Ok(())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_message(reader: &mut BufReader<std::process::ChildStdout>) -> Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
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
    if length > MAX_MESSAGE {
        bail!("lsp message too large");
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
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

    #[test]
    fn utf16_character_counts_non_bmp_scalars() {
        assert_eq!(utf16_character("a😀b", 1, 2), 1);
        assert_eq!(utf16_character("a😀b", 1, 6), 3);
    }

    #[test]
    fn lsp_update_matches_one_call_column() -> Result<()> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("../schema.sql"))?;
        db.execute(
            "INSERT INTO code_file(id,project,path,digest) VALUES(1,'/p','a.rs','d')",
            [],
        )?;
        db.execute(
            "INSERT INTO code_symbol(id,file,name,qualified,kind,first_line,last_line,snippet,calls)
             VALUES(1,1,'run','run','function',1,2,'fn run(){}','[]'),
                    (2,1,'helper','helper','function',3,4,'fn helper(){}','[]')",
            [],
        )?;
        db.execute(
            "INSERT INTO code_call(caller,name,receiver,line,col,target,resolution,confidence)
             VALUES(1,'helper','',2,5,NULL,'unresolved',0.2),
                    (1,'other','',2,15,NULL,'unresolved',0.2)",
            [],
        )?;
        let updated = db.execute(
            "UPDATE code_call SET target=2, resolution='lsp', confidence=0.95
             WHERE caller=1 AND line=2 AND col=5 AND target IS NULL",
            [],
        )?;
        assert_eq!(updated, 1);
        let other: Option<i64> =
            db.query_row("SELECT target FROM code_call WHERE name='other'", [], |r| {
                r.get(0)
            })?;
        assert_eq!(other, None);
        Ok(())
    }
}
