//! Memora local workspace HTTP adapter.
//! Loopback routing, session auth, and static assets live here. Application
//! lifecycle and command dispatch go through `memora-runtime`. MCP has no access
//! to this API. Browser clients use `/api`. Desktop UI calls the runtime in-process
//! and starts this adapter only to open the current session in an external browser.
use crate::{Center, MemoraService};
use anyhow::{Context as _, Result};
pub use memora_runtime::models;
pub use memora_runtime::native;
use memora_runtime::{Command, Workbench as App, WorkbenchHandle};
use serde_json::json;
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use tiny_http::{Header, Method, Request, Response, Server};

pub struct Workbench {
    app: WorkbenchHandle,
    pub models: Arc<Mutex<models::Models>>,
    server: Server,
    origin: String,
    key: String,
}

impl Workbench {
    pub fn bind(center: Center, port: u16) -> Result<Self> {
        Self::bind_service(center.into_service(), port)
    }
    pub fn bind_service(service: MemoraService, port: u16) -> Result<Self> {
        let home = std::env::home_dir().context("no home")?;
        let (db, project) = service.into_store().into_parts();
        Self::share(
            WorkbenchHandle::from_app(App::from_store(
                crate::MemoryStore::registered(db, project),
                home,
            )?),
            port,
        )
    }
    pub fn open(db: PathBuf, home: PathBuf, project: Option<PathBuf>, port: u16) -> Result<Self> {
        Self::share(WorkbenchHandle::open(db, home, project)?, port)
    }
    /// Serve an already opened runtime workbench on loopback HTTP.
    ///
    /// Desktop uses this so the "open in browser" action can share the same
    /// in-process [`WorkbenchHandle`] as the native UI.
    pub fn share(app: WorkbenchHandle, port: u16) -> Result<Self> {
        let (server, origin, key) = Self::prepare(port)?;
        let models = app.models();
        Ok(Self {
            app,
            models,
            server,
            origin,
            key,
        })
    }
    fn prepare(port: u16) -> Result<(Server, String, String)> {
        let server = Server::http(("127.0.0.1", port)).map_err(|e| anyhow::anyhow!("{e}"))?;
        let origin = format!("http://{}", server.server_addr());
        let mut bytes = [0u8; 24];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("{e}"))?;
        let key = blake3::hash(&bytes).to_hex().to_string();
        Ok((server, origin, key))
    }
    pub fn url(&self) -> String {
        format!("{}/#{}", self.origin, self.key)
    }
    pub fn run(mut self) {
        let mut tick = std::time::Instant::now();
        loop {
            if std::time::Instant::now() >= tick {
                let now = UNIX_EPOCH.elapsed().unwrap_or_default().as_secs() as i64;
                if let Err(err) = self.app.tick(now) {
                    eprintln!("Memora background sync: {err}");
                }
                tick = std::time::Instant::now() + std::time::Duration::from_secs(2);
            }
            let mut req = match self
                .server
                .recv_timeout(tick.saturating_duration_since(std::time::Instant::now()))
            {
                Ok(Some(req)) => req,
                Ok(None) => continue,
                Err(_) => break,
            };
            let (status, mime, body) = self.respond(&mut req);
            let mut response = Response::from_string(body).with_status_code(status);
            for (key, val) in [
                ("Content-Type", mime),
                ("Cache-Control", "no-store"),
                ("Referrer-Policy", "no-referrer"),
                ("X-Content-Type-Options", "nosniff"),
                (
                    "Content-Security-Policy",
                    "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; connect-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
                ),
            ] {
                response.add_header(Header::from_bytes(key, val).unwrap());
            }
            let _ = req.respond(response);
        }
    }
    fn respond(&mut self, req: &mut Request) -> (u16, &'static str, String) {
        let json = "application/json; charset=utf-8";
        let header = |key: &'static str| {
            req.headers()
                .iter()
                .find(|h| h.field.equiv(key))
                .map(|h| h.value.as_str())
        };
        let denied = (403, json, r#"{"error":"Access denied"}"#.to_owned());
        if header("Host") != self.origin.strip_prefix("http://") {
            return denied;
        }
        match (req.method(), req.url()) {
            (&Method::Get, "/") => (
                200,
                "text/html; charset=utf-8",
                include_str!("../web/index.html").into(),
            ),
            (&Method::Get, "/memora.svg") => (
                200,
                "image/svg+xml",
                include_str!("../web/memora.svg").into(),
            ),
            (&Method::Get, "/app.js") => (
                200,
                "text/javascript; charset=utf-8",
                concat!(
                    include_str!("../web/app.js"),
                    "\n",
                    include_str!("../web/models.js"),
                    "\n",
                    include_str!("../web/brief.js"),
                    "\n",
                    include_str!("../web/connect.js"),
                    "\n",
                    include_str!("../web/settings.js"),
                    "\n",
                    include_str!("../web/discovery.js"),
                    "\n",
                    include_str!("../web/library.js"),
                    "\n",
                    include_str!("../web/code-search.js"),
                    "\n",
                    include_str!("../web/chat.js")
                )
                .into(),
            ),
            (&Method::Get, "/style.css") => (
                200,
                "text/css; charset=utf-8",
                concat!(
                    include_str!("../web/shell.css"),
                    "\n",
                    include_str!("../web/style.css"),
                    "\n",
                    include_str!("../web/brief.css"),
                    "\n",
                    include_str!("../web/connect.css"),
                    "\n",
                    include_str!("../web/discovery.css"),
                    "\n",
                    include_str!("../web/library.css"),
                    "\n",
                    include_str!("../web/chat.css")
                )
                .into(),
            ),
            (&Method::Post, "/api") => {
                if header("X-Memora") != Some(self.key.as_str())
                    || header("Origin") != Some(&self.origin)
                {
                    return denied;
                }
                let Ok(scope) = header("X-Memora-Project")
                    .map(str::parse::<i64>)
                    .transpose()
                else {
                    return denied;
                };
                let Ok(cmd) =
                    serde_json::from_reader::<_, Command>(req.as_reader().take(256 * 1024))
                else {
                    return (400, json, r#"{"error":"Invalid request"}"#.into());
                };
                let now = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_secs() as i64;
                match self.app.dispatch(cmd, scope, now) {
                    Ok(result) => (200, json, result.to_string()),
                    Err(e) => (422, json, json!({"error":e.to_string()}).to_string()),
                }
            }
            _ => (404, json, "{}".into()),
        }
    }
}
