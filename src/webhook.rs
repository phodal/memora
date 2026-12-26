//! Metadata-only outbox. No requests on approval, daemon ticks, or application startup.
use super::*;
use ring::hmac;
use rusqlite::{OptionalExtension, params};
use serde_json::json;

#[derive(Subcommand)]
pub(super) enum WebhookCmd {
    /// Start queueing future events for an HTTPS endpoint (HTTP only on loopback).
    Configure {
        url: String,
    },
    Status,
    /// Send up to 32 events using MEMORA_WEBHOOK_SECRET. Failures stay queued.
    Flush,
    /// Stop queueing and discard this project's pending deliveries.
    Disable,
}

fn validate(url: &str) -> Result<()> {
    let uri = url.parse::<ureq::http::Uri>()?;
    let authority = uri.authority().context("missing endpoint host")?;
    ensure!(
        url.len() <= 2048
            && !url.contains(['#', '\\', '?'])
            && !authority.as_str().contains('@')
            && !authority.host().is_empty(),
        "use a URL without credentials, query or fragment"
    );
    ensure!(
        uri.scheme_str() == Some("https")
            || (uri.scheme_str() == Some("http")
                && matches!(uri.host(), Some("127.0.0.1" | "[::1]"))),
        "HTTPS required except on loopback"
    );
    Ok(())
}

pub(super) fn run(s: &MemoraService, cmd: WebhookCmd) -> Result<()> {
    let db = s.connection();
    let project = s.project();
    let mut sent = 0;
    match cmd {
        WebhookCmd::Configure { url } => {
            validate(&url)?;
            ensure!(
                db.execute(
                    "INSERT OR IGNORE INTO webhook_target VALUES(?,?)",
                    params![project, url]
                )? == 1,
                "disable the current target before configuring another"
            );
        }
        WebhookCmd::Disable => {
            db.execute("DELETE FROM webhook_target WHERE project=?", [project])?;
        }
        WebhookCmd::Status => {}
        WebhookCmd::Flush => {
            let secret =
                std::env::var("MEMORA_WEBHOOK_SECRET").context("missing MEMORA_WEBHOOK_SECRET")?;
            ensure!(secret.len() >= 32, "use at least 32 secret bytes");
            let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
            let agent = ureq::Agent::config_builder()
                .proxy(None)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(5)))
                .build()
                .new_agent();
            for _ in 0..32 {
                let Some((event_id,memory_id,event,created,url))=db.query_row(
                "UPDATE webhook_outbox SET lease_until=unixepoch()+30,attempts=attempts+1
                 WHERE id=(SELECT min(id) FROM webhook_outbox WHERE project=?1) AND lease_until<=unixepoch()
                 RETURNING event_id,memory_id,event,created,(SELECT url FROM webhook_target WHERE project=?1)",
                 [project],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?))).optional()? else {break};
                validate(&url)?;
                let body = serde_json::to_string(
                    &json!({"id":event_id,"memory_id":memory_id,"event":event,"created_at":created}),
                )?;
                let ts = now().to_string();
                let tag = hmac::sign(&key, format!("{ts}.{body}").as_bytes());
                let signature = tag
                    .as_ref()
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                let accepted = agent
                    .post(&url)
                    .header("Content-Type", "application/json")
                    .header("Memora-Timestamp", &ts)
                    .header("Memora-Signature", format!("sha256={signature}"))
                    .send(body.as_bytes())
                    .is_ok_and(|r| r.status().is_success());
                if !accepted {
                    db.execute(
                        "UPDATE webhook_outbox SET lease_until=0 WHERE event_id=?",
                        [event_id],
                    )?;
                    anyhow::bail!("webhook was not acknowledged, retry with flush")
                }
                db.execute("DELETE FROM webhook_outbox WHERE event_id=?", [event_id])?;
                sent += 1;
            }
        }
    }
    output(db.query_row("SELECT (SELECT url FROM webhook_target WHERE project=?1),count(*),coalesce(sum(attempts),0) FROM webhook_outbox WHERE project=?1",[project],|r|Ok(json!({"url":r.get::<_,Option<String>>(0)?,"queued":r.get::<_,i64>(1)?,"pending_attempts":r.get::<_,i64>(2)?,"sent":sent})))?)
}
