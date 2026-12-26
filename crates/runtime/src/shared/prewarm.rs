//! Bounded, best-effort cache fills. The workbench never waits for inference.
//! Queue only scope and IDs, then check the current scope and evidence on a separate connection.
use super::{Channel, eligible, matching, vectors};
use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::{
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::Duration,
};

#[derive(Clone)]
pub(super) struct Job {
    pub(super) id: i64,
    pub(super) target: String,
    pub(super) channel: Channel,
}

#[derive(Default)]
pub(crate) struct Prewarm(Option<SyncSender<Job>>, Option<SyncSender<Job>>);

impl Prewarm {
    pub(crate) fn schedule(&mut self, db: &Connection, id: i64, target: String, channel: Channel) {
        if self.0.is_none() {
            let Some(path) = db.path().filter(|p| !p.is_empty() && *p != ":memory:") else {
                return;
            };
            let path = path.to_owned();
            let index_path = path.clone();
            let (sender, receiver) = mpsc::sync_channel(2 * matching::MAX_CONDITIONS);
            if thread::Builder::new()
                .name("shared-facets".into())
                .spawn(move || super::facets::build::run(index_path, receiver))
                .is_ok()
            {
                self.1 = Some(sender);
            }
            let (tx, rx) = mpsc::sync_channel(matching::MAX_CONDITIONS);
            if thread::Builder::new()
                .name("shared-prewarm".into())
                .spawn(move || run(path, rx))
                .is_err()
            {
                return;
            }
            self.0 = Some(tx);
        }
        let job = Job {
            id,
            target,
            channel,
        };
        for tx in [&self.0, &self.1].into_iter().flatten() {
            let _ = tx.try_send(job.clone());
        }
    }
}

fn run(path: String, rx: Receiver<Job>) {
    while let Ok(first) = rx.recv() {
        // Leave immediate foreground lookups a head start. Merge a burst
        // without extending the delay whenever another grant arrives.
        thread::sleep(Duration::from_millis(220));
        let mut jobs = vec![first];
        jobs.extend(rx.try_iter().take(matching::MAX_CONDITIONS - 1));
        while let Some(job) = jobs.pop() {
            let mut ids = vec![job.id];
            jobs.retain(|other| {
                if job.target == other.target && job.channel.name() == other.channel.name() {
                    ids.push(other.id);
                    false
                } else {
                    true
                }
            });
            let _ = warm(&path, &job, &ids);
        }
    }
}

fn warm(path: &str, job: &Job, ids: &[i64]) -> Result<()> {
    // A workbench may have closed or its library may have been removed.
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_millis(25))?;
    db.pragma_update(None, "foreign_keys", true)?;
    let rules = eligible(&db, &job.target, job.channel, memora_storage::unix_now())?;
    let port = memora_model::Settings::read(&db)?.embedding;
    let pending: Vec<_> = matching::resolve(&rules)
        .0
        .filter(|r| r.semantic && ids.contains(&r.id) && !vectors::cached(&db, port, r))
        .collect();
    if !pending.is_empty() {
        // Same probe, grant identity, deadline and revoke-safe publication as recall.
        vectors::encode(&db, port, &[], &pending)?;
    }
    Ok(())
}
