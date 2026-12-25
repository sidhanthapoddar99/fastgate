//! Only a native test, never a listing or build, may borrow a private case.
use super::Cases;
use crate::{
    contract::RunCtx,
    process::{NativeCase, NativeRan},
};
use std::{sync::atomic::Ordering, time::Instant};

impl RunCtx<'_> {
    /// Fallback captures require exclusive ownership of the runner's children.
    pub fn exclusive_case_setup(&self) -> bool {
        self.cases
            .is_some_and(|cases| cases.own() && !cases.capture.can_overlap())
    }

    /// Says how many tests will run, so that no more copies are made for them than they take.
    pub fn expect_cases(&self, tests: usize) {
        if let Some(cases) = self.cases {
            cases.expect(tests);
        }
    }

    /// The number of private rows funded for concurrent cases of this target.
    pub fn resource_case_limit(&self) -> u32 {
        if self.exclusive_case_setup() {
            1
        } else {
            self.cases.map_or(u32::MAX, Cases::width)
        }
    }

    /// Only the final case process receives the endpoints. Its launcher and
    /// siblings remain unchanged, including during a second look at a failure. The case's own
    /// copies end at `until`, when the target's time is over.
    pub fn run_native(&self, label: &str, until: Instant, case: NativeCase<'_>) -> NativeRan {
        let Some(cases) = self.cases else {
            return self.launcher.native_case(case);
        };
        let mut instance = match cases.open(label, self.launcher, until) {
            Ok(instance) => instance,
            Err(why) => return NativeRan::unstarted(why),
        };
        let workers = instance.active();
        let exports = std::mem::take(&mut workers.exports);
        let (outputs, connections) = self.launcher.resource_env(exports);
        let mut extra = case.extra_env.to_vec();
        let own_values = case.own_values || !outputs.is_empty();
        extra.extend(outputs);
        let stop = || {
            case.stop.is_some_and(|f| f())
                || workers.loss.iter().any(|flag| flag.load(Ordering::Acquire))
        };
        let cap = case
            .cap
            .min(until.saturating_duration_since(Instant::now()));
        let ran = self.launcher.native_case(NativeCase {
            extra_env: &extra,
            own_values,
            copy: case.copy.or(connections.as_ref()),
            cap,
            stop: Some(&stop),
            pooled: case.pooled && !self.exclusive_case_setup(),
            ..case
        });
        let clean = ran.retired && ran.finished.as_ref().is_ok_and(|done| !done.survivors);
        instance.close(clean);
        ran
    }
}
