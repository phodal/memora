//! Only the controller touches SQLite. Workers have at most one outstanding
//! batch each. A slow CPU completion never imposes a barrier on Metal.
use super::{
    FOREGROUND, Models, Request,
    budget::{Budget, Plan, Policy},
    scheduler::{Endpoint, Permit},
};
use anyhow::{Result, ensure};
use memora_code::schedule::{self, KindTokens, RateModel, Throughput};
use memora_context::code::{AutoQueue, Batch, IndexTimer, Priority};
use memora_memory::{embedding, models};
use std::{
    sync::{Mutex, Weak, atomic::Ordering, mpsc},
    thread,
    time::{Duration, Instant},
};

type Host = Weak<Mutex<Models>>;

struct Completed {
    batch: Batch,
    helper: bool,
    elapsed: Duration,
    endpoint: Endpoint,
    result: Result<(Vec<embedding::Unit>, Option<usize>)>,
}

struct Lane {
    tx: mpsc::SyncSender<(Endpoint, Batch, Permit, Plan, Option<f64>)>,
    budget: Budget,
    active: Option<Priority>,
    sent: Option<Instant>,
    model: RateModel,
}

impl Lane {
    fn start(helper: bool, parallel: bool, tx: mpsc::Sender<Completed>) -> Result<Self> {
        let (sender, rx) = mpsc::sync_channel::<(Endpoint, Batch, Permit, Plan, Option<f64>)>(1);
        thread::Builder::new()
            .name(
                if helper {
                    "memora-code-cpu"
                } else {
                    "memora-code-primary"
                }
                .into(),
            )
            .spawn(move || {
                let client = embedding::client(15);
                for (endpoint, batch, permit, plan, predicted) in rx {
                    let mut timer = IndexTimer::start();
                    let start = Instant::now();
                    let texts = batch.texts();
                    let result = permit.infer(&client, &texts);
                    let elapsed = start.elapsed();
                    let device = if helper { "cpu" } else { "primary" };
                    timer.record(
                        if helper { "batch.cpu" } else { "batch.primary" },
                        batch.kind(),
                        texts.len(),
                        batch.bytes(),
                    );
                    timer.record("batch.tokens", device, batch.tokens(), batch.copies());
                    timer.record(
                        "batch.infer",
                        device,
                        texts.len(),
                        elapsed.as_millis() as usize,
                    );
                    if let Ok((_, tokens)) = &result {
                        timer.record(
                            if tokens.is_some() {
                                "batch.prompt_tokens"
                            } else {
                                "batch.estimated_tokens"
                            },
                            batch.kind(),
                            tokens.unwrap_or_else(|| batch.tokens()),
                            batch.bytes(),
                        );
                        if let Some(target) = plan.target_ms {
                            timer.record(
                                "batch.budget_ms",
                                batch.kind(),
                                target as usize,
                                elapsed.as_millis() as usize,
                            );
                            if let Some(ms) = predicted {
                                timer.record(
                                    "batch.prediction_us",
                                    batch.kind(),
                                    (ms * 1000.) as usize,
                                    elapsed.as_micros() as usize,
                                );
                            }
                        }
                    }
                    if tx
                        .send(Completed {
                            batch,
                            endpoint,
                            helper,
                            elapsed,
                            result,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            tx: sender,
            budget: Budget::new(Policy::configured(), parallel, helper),
            active: None,
            sent: None,
            model: RateModel::prior(!helper && parallel),
        })
    }

    fn take(
        &self,
        queue: &mut AutoQueue<'_>,
        helper: bool,
        interactive: bool,
        duration: Duration,
        ceiling: usize,
    ) -> Result<Option<(Batch, Plan)>> {
        let Some(kind) = queue.next_kind() else {
            return Ok(None);
        };
        let mut plan = self.budget.plan(kind, interactive);
        let batch = if self.budget.scheduled() {
            plan.target_ms = Some(duration.as_millis() as u64);
            let limits = self.model.batch(duration, ceiling);
            #[cfg(test)]
            let limits = {
                let mut limits = limits;
                if let Some((ms, bytes)) =
                    self.budget.interactive_limit(kind, duration, interactive)
                {
                    plan.target_ms = Some(ms);
                    limits.bytes = limits.bytes.min(bytes);
                }
                limits
            };
            queue.take_limited(helper, limits)?
        } else {
            queue.take(helper, plan.count, plan.bytes)?
        };
        Ok(batch.map(|b| (b, plan)))
    }

    fn send(&mut self, endpoint: Endpoint, batch: Batch, permit: Permit, plan: Plan) -> Result<()> {
        self.active = Some(batch.priority());
        self.sent = Some(Instant::now());
        let prediction = self.budget.predict(batch.kind(), batch.bytes());
        self.tx
            .send((endpoint, batch, permit, plan, prediction))
            .map_err(|_| anyhow::anyhow!("code worker stopped"))
    }
}

pub(crate) struct Pool {
    host: Host,
    router: std::sync::Arc<super::router::Router>,
    primary: Lane,
    cpu: Lane,
    rx: mpsc::Receiver<Completed>,
    endpoint: Option<Endpoint>,
    cpu_enabled: bool,
    helper: Option<(u32, u16)>,
    helper_ready: bool,
    check_helper: Instant,
    failures: u32,
    item_ceiling: usize,
    batch_budget: Duration,
    paused: bool,
    kinds: KindTokens,
    wall: super::eta::WallEta,
    retry: Option<Instant>,
    paused_until: Option<Instant>,
}

const PAUSE_AFTER: u32 = 3;

fn retry_delay(failures: u32) -> Duration {
    if failures < PAUSE_AFTER {
        Duration::from_secs(1 << failures.min(4))
    } else {
        primary_pause(failures)
    }
}

fn primary_pause(failures: u32) -> Duration {
    let start = if cfg!(test) {
        Duration::from_millis(40)
    } else {
        Duration::from_secs(10)
    };
    let cap = if cfg!(test) {
        Duration::from_millis(160)
    } else {
        Duration::from_secs(60)
    };
    start
        .saturating_mul(1u32 << failures.saturating_sub(PAUSE_AFTER).min(3))
        .min(cap)
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.stop_helper();
    }
}

impl Pool {
    pub fn new(
        host: &Host,
        endpoint: Option<Endpoint>,
        parallel: bool,
        cpu_enabled: bool,
        router: std::sync::Arc<super::router::Router>,
        batch_budget: Duration,
    ) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        if let Some(expected) = endpoint {
            let models = host
                .upgrade()
                .ok_or_else(|| anyhow::anyhow!("model host stopped"))?;
            let mut guard = models.lock().unwrap();
            let (current, _) = router.bind(&mut guard, expected.port)?;
            ensure!(expected == current, "embedding instance changed");
        }
        Ok(Self {
            host: host.clone(),
            router,
            primary: Lane::start(false, parallel, tx.clone())?,
            cpu: Lane::start(true, parallel, tx)?,
            rx,
            endpoint,
            cpu_enabled,
            helper: None,
            helper_ready: false,
            check_helper: Instant::now(),
            failures: 0,
            item_ceiling: if parallel { 32 } else { 8 },
            batch_budget,
            paused: false,
            kinds: KindTokens::default(),
            wall: Default::default(),
            retry: None,
            paused_until: None,
        })
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    fn sync_capacity(&mut self) {
        let helper = self
            .helper
            .filter(|_| self.cpu_enabled && self.helper_ready)
            .map(|h| h.0);
        self.wall.start(helper, Instant::now());
    }

    pub fn wall_eta(
        &mut self,
        queue: &AutoQueue<'_>,
        target: schedule::Readiness,
    ) -> (Option<f64>, Option<f64>) {
        if queue.depths().summary_open() > 0 {
            self.sync_capacity();
        }
        self.wall.estimate(queue.work(), queue.depths(), target)
    }

    pub fn throughput(&self) -> Throughput {
        // A stopped helper keeps its old samples on the lane. Leave them out
        // until a live helper process exists again.
        // `cpu_enabled` drops on a helper error even if `retire` cannot clear
        // `helper` while a query still holds the CPU route.
        let helper = (self.cpu_enabled && self.helper.is_some()).then_some(&self.cpu.model);
        Throughput::from_lanes(
            &self.primary.model,
            helper,
            &self.kinds,
            self.paused,
            self.batch_budget,
        )
    }

    pub fn active(&self) -> Option<Priority> {
        self.primary.active.or(self.cpu.active)
    }

    pub fn paused(&self) -> bool {
        self.paused_until
            .is_some_and(|until| Instant::now() < until)
            || self.router.primary.blocked()
    }

    pub fn retrying(&self) -> bool {
        self.retry.is_some_and(|at| Instant::now() < at)
    }

    fn stop_helper(&mut self) {
        if self.router.retire()
            && let Some((child, port)) = self.helper.take()
            && let Some(host) = self.host.upgrade()
            && let Some(endpoint) = self.endpoint
        {
            self.helper_ready = false;
            self.cpu.model = RateModel::prior(false);
            let mut models = host.lock().unwrap();
            if models.helper_matches(endpoint.pid, child, port) {
                models.stop_helper()
            }
        }
    }

    fn helper_port(&mut self, pid: u32) -> Option<u16> {
        if !self.cpu_enabled || Instant::now() < self.check_helper {
            return None;
        }
        let host = self.host.upgrade()?;
        let endpoint = host.lock().unwrap().helper(pid);
        let Ok((id, port)) = endpoint else {
            self.cpu_enabled = false;
            self.stop_helper();
            return None;
        };
        if self.helper == Some((id, port)) && self.helper_ready {
            return Some(port);
        }
        self.helper = Some((id, port));
        if models::catalog(port, None, embedding::MODEL).is_ok() {
            self.helper_ready = true;
            return Some(port);
        }
        // A starting helper must not delay the next primary dispatch.
        // Keep the real child ID so cleanup can still stop this process.
        self.helper_ready = false;
        self.check_helper = Instant::now() + Duration::from_millis(200);
        None
    }

    fn valid(&self, endpoint: Endpoint, helper: bool) -> bool {
        let (Some(host), Some(primary)) = (self.host.upgrade(), self.endpoint) else {
            return false;
        };
        let mut host = host.lock().unwrap();
        host.embedding_identity(primary.port).ok() == Some((primary.launch, primary.pid))
            && if helper {
                host.helper_matches(primary.pid, endpoint.pid, endpoint.port)
            } else {
                endpoint == primary
            }
    }

    pub fn dispatch(&mut self, queue: &mut AutoQueue<'_>, job: &Request) -> Result<()> {
        if !schedule::admit_batch(self.paused)
            || self.paused()
            || !job.active()
            || FOREGROUND.load(Ordering::Acquire) > 0
        {
            return Ok(());
        }
        let Some(primary) = self.endpoint else {
            return Ok(());
        };
        let router = self.router.clone();
        let allowed =
            || job.active() && FOREGROUND.load(Ordering::Acquire) == 0 && !router.interactive();
        if self.primary.active.is_none()
            && !self.router.primary.busy()
            && let Some((batch, plan)) = self.primary.take(
                queue,
                false,
                self.router.interactive(),
                self.batch_budget,
                self.item_ceiling,
            )?
        {
            let Some(models) = self.host.upgrade() else {
                queue.retry(batch);
                return Ok(());
            };
            let mut host = models.lock().unwrap();
            let (current, epoch) = self.router.bind(&mut host, primary.port)?;
            let Some(permit) = self
                .router
                .primary
                .background(epoch, || current == primary && allowed())
            else {
                queue.retry(batch);
                return Ok(());
            };
            self.primary.send(primary, batch, permit, plan)?;
        }
        if self.failures < PAUSE_AFTER
            && self.cpu.active.is_none()
            && queue.backlog() > 320
            && let Some(port) = self.helper_port(primary.pid)
            && let Some((child, _)) = self.helper
        {
            self.sync_capacity();
            let endpoint = Endpoint {
                launch: primary.launch,
                pid: child,
                port,
            };
            if !self.valid(endpoint, true) {
                return Ok(());
            }
            let version = self.router.set_helper(primary.pid, endpoint);
            if self.router.reserve_helper() || self.router.cpu.busy() || self.router.cpu.blocked() {
                return Ok(());
            }
            if let Some((batch, plan)) = self.cpu.take(queue, true, false, self.batch_budget, 32)? {
                if self.valid(endpoint, true)
                    && let Some(permit) = self.router.cpu.background(version, allowed)
                {
                    self.cpu.send(endpoint, batch, permit, plan)?;
                } else {
                    queue.retry(batch)
                }
            }
        }
        Ok(())
    }

    pub fn idle(&mut self) {
        if self.cpu.active.is_none() {
            self.stop_helper();
        }
    }

    pub fn collect(&mut self, queue: &mut AutoQueue<'_>, job: &Request) -> Result<()> {
        let done = match self.rx.recv_timeout(Duration::from_millis(50)) {
            Ok(done) => done,
            Err(mpsc::RecvTimeoutError::Timeout) => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let lane = if done.helper {
            &mut self.cpu
        } else {
            &mut self.primary
        };
        lane.active = None;
        if let Some(sent) = lane.sent.take() {
            let mut timer = IndexTimer::start();
            timer.record(
                "batch.wait",
                if done.helper { "cpu" } else { "primary" },
                done.batch.texts().len(),
                sent.elapsed().as_millis() as usize,
            );
        }
        if !job.active() {
            return Ok(());
        }
        if !self.valid(done.endpoint, done.helper) {
            queue.retry(done.batch);
            if done.helper {
                self.cpu_enabled = false;
                self.stop_helper();
            }
            return Ok(());
        }
        match done.result {
            Ok((vectors, tokens)) => {
                let n = vectors.len();
                let lane = if done.helper {
                    &mut self.cpu
                } else {
                    self.record_primary_success();
                    &mut self.primary
                };
                let actual = tokens.unwrap_or_else(|| done.batch.tokens());
                lane.model.observe(n, actual, done.elapsed);
                self.kinds.observe(done.batch.kind(), n, actual);
                lane.budget
                    .observe(done.batch.kind(), done.batch.bytes(), tokens, done.elapsed);
                if !job.active() {
                    return Ok(());
                }
                let kind = done.batch.kind();
                queue.commit_if(done.batch, vectors, || job.active())?;
                self.wall.commit(kind, n, Instant::now());
                job.update(|s| {
                    if done.helper {
                        s.cpu_vectors += n;
                    } else {
                        s.primary_vectors += n;
                    }
                });
            }
            Err(e) => {
                let mut timer = IndexTimer::start();
                timer.record(
                    "batch.retry",
                    if done.helper { "cpu" } else { "primary" },
                    done.batch.texts().len(),
                    0,
                );
                queue.retry(done.batch);
                eprintln!("Memora code vectors: {e}");
                if done.helper {
                    self.cpu_enabled = false;
                    self.stop_helper();
                } else {
                    self.record_primary_failure();
                }
            }
        }
        Ok(())
    }

    fn record_primary_success(&mut self) {
        self.retry = None;
        self.failures = 0;
        self.paused_until = None;
    }

    fn record_primary_failure(&mut self) {
        self.failures += 1;
        let delay = retry_delay(self.failures);
        let until = Instant::now() + delay;
        self.retry = Some(until);
        if self.failures >= PAUSE_AFTER {
            self.paused_until = Some(until);
        }
        self.primary.budget.backoff();
        self.primary.model.infer_tokens_per_sec =
            (self.primary.model.infer_tokens_per_sec / 2.).max(1.);
    }
}

#[cfg(test)]
#[path = "bench.rs"]
mod bench;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Models;
    use std::sync::Arc;

    fn pool() -> (Arc<Mutex<Models>>, Pool) {
        let host = Arc::new(Mutex::new(Models::default()));
        let pool = Pool::new(
            &Arc::downgrade(&host),
            None,
            false,
            false,
            std::sync::Arc::new(super::super::router::Router::default()),
            Duration::from_millis(250),
        )
        .unwrap();
        (host, pool)
    }

    #[test]
    fn consecutive_primary_failures_pause_then_probe_and_recover() {
        let (_host, mut pool) = pool();
        pool.record_primary_failure();
        pool.record_primary_failure();
        assert!(!pool.paused());
        assert!(pool.retrying());

        pool.record_primary_failure();
        assert!(pool.paused());
        assert!(pool.retrying());
        thread::sleep(primary_pause(3) + Duration::from_millis(20));
        assert!(!pool.paused());
        assert!(!pool.retrying());

        pool.record_primary_failure();
        assert!(pool.paused());
        thread::sleep(primary_pause(3) + Duration::from_millis(20));
        assert!(pool.paused());
        thread::sleep(primary_pause(4));
        assert!(!pool.paused());

        pool.record_primary_success();
        assert!(!pool.paused());
        assert!(!pool.retrying());
        assert_eq!(pool.failures, 0);
        pool.record_primary_failure();
        pool.record_primary_failure();
        pool.record_primary_failure();
        assert!(pool.paused());
        thread::sleep(primary_pause(3) + Duration::from_millis(20));
        pool.record_primary_success();
        assert!(!pool.paused());
        assert_eq!(pool.failures, 0);
    }
}
