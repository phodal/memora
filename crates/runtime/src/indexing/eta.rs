//! Measure useful throughput on the controller clock. Parallel workers share
//! one timeline. Retries, SQL and foreground pauses cost time but add no inputs.
use memora_code::schedule::{
    BRIEF_TOKEN_PRIOR, IndexWork, MODULE_TOKEN_PRIOR, QueueDepths, Readiness,
};
use std::time::Instant;

#[derive(Default)]
struct Cost {
    seconds: f64,
    inputs: f64,
}

impl Cost {
    fn observe(&mut self, n: usize, elapsed: f64, prior: Option<f64>) {
        // A type transition can include one-time tail ordering or a query.
        // Give the existing forecast one second of weight, so a single
        // expensive transition is not extrapolated to every remaining batch.
        if self.inputs == 0.
            && let Some(seconds) = prior
        {
            self.seconds = 1.;
            self.inputs = 1. / seconds;
        }
        // Decay in seconds of work of this kind, independent of batch size.
        let keep = (-elapsed / 30.).exp();
        self.seconds = self.seconds * keep + elapsed;
        self.inputs = self.inputs * keep + n as f64;
    }

    fn per_input(&self) -> Option<f64> {
        (self.seconds > 0.).then_some(self.seconds / self.inputs)
    }
}

/// The primary endpoint lives for the lifetime of a Pool. Recalibrate when
/// its CPU helper changes, even if the replacement uses the same port.
#[derive(Default)]
pub(super) struct WallEta {
    helper: Option<u32>,
    last: Option<Instant>,
    brief: Cost,
    module: Cost,
}

impl WallEta {
    pub fn start(&mut self, helper: Option<u32>, now: Instant) {
        if self.last.is_none() || self.helper != helper {
            *self = Self {
                helper,
                last: Some(now),
                ..Self::default()
            };
        }
    }

    pub fn commit(&mut self, kind: &str, inputs: usize, now: Instant) {
        let ratio = MODULE_TOKEN_PRIOR / BRIEF_TOKEN_PRIOR;
        let (cost, prior) = match kind {
            "brief" => (&mut self.brief, self.module.per_input().map(|s| s / ratio)),
            "module" => (&mut self.module, self.brief.per_input().map(|s| s * ratio)),
            _ => return,
        };
        if let Some(last) = self.last.replace(now) {
            cost.observe(inputs, now.duration_since(last).as_secs_f64(), prior);
        }
    }

    pub fn estimate(
        &self,
        work: IndexWork,
        depths: QueueDepths,
        target: Readiness,
    ) -> (Option<f64>, Option<f64>) {
        let ratio = MODULE_TOKEN_PRIOR / BRIEF_TOKEN_PRIOR;
        let (brief, module) = match (self.brief.per_input(), self.module.per_input()) {
            (None, None) => return (None, None),
            (Some(b), None) => (b, b * ratio),
            (None, Some(m)) => (m / ratio, m),
            (Some(b), Some(m)) => (b, m),
        };
        // Changed files can include both modules and symbols.
        let total = brief * work.brief.remaining as f64 + module * work.module.remaining as f64;
        let tail = match target {
            Readiness::SummaryIndexComplete => 0.,
            Readiness::ModuleCoverageReady => brief * depths.brief as f64,
            Readiness::FileCoverageReady => {
                brief * depths.brief as f64 + module * depths.modules as f64
            }
            _ => total,
        };
        (Some(total), Some(tail))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn first_module_after_sort_does_not_extrapolate_setup_cost() {
        let mut eta = WallEta::default();
        let t = Instant::now();
        eta.start(None, t);
        eta.commit("brief", 250, t + Duration::from_secs(1));
        eta.commit("module", 4, t + Duration::from_millis(1900));
        assert!(eta.module.per_input().unwrap() < 0.03);
    }

    #[test]
    fn body_is_not_a_sample_and_capacity_changes_invalidate_calibration() {
        let mut eta = WallEta::default();
        let t = Instant::now();
        let mut work = IndexWork::default();
        work.brief.remaining = 3;
        work.body.remaining = 400;
        work.module.remaining = 2;
        let d = QueueDepths {
            brief: 3,
            changed: 1,
            modules: 1,
            demand: 400,
            ..Default::default()
        };
        let file = Readiness::FileCoverageReady;
        eta.start(None, t);
        eta.commit("body", 9, t + Duration::from_secs(1));
        assert_eq!(eta.estimate(work, d, file), (None, None));
        eta.commit("brief", 2, t + Duration::from_secs(2));
        eta.commit("module", 1, t + Duration::from_secs(6));
        let (total, tail) = eta.estimate(work, d, file);
        let module = eta.module.per_input().unwrap();
        assert!((3.0..4.0).contains(&module));
        assert_eq!((total, tail), (Some(3. + 2. * module), Some(3. + module)));
        assert_eq!(
            eta.estimate(work, d, Readiness::ModuleCoverageReady).1,
            Some(3.)
        );
        for helper in [Some(1), Some(2), None] {
            eta.start(helper, t);
            assert_eq!(eta.estimate(work, d, file), (None, None));
            eta.commit("brief", 2, t + Duration::from_secs(2));
            assert!(eta.estimate(work, d, file).0.is_some());
        }
    }
}
