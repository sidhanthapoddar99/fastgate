//! The `phases` object of a target and of a run in `run --json`: where the time went, as the
//! runners timed it.

use fastgate_base::time::millis;
use fastgate_run::session::TargetReport;
use serde::Serialize;
use serde_json::{Value, json};

/// Where a target's time went, as its runner timed it: the build calls' wall time and the CPU
/// its cgroup charged while they ran, the span of its test processes, and the time its build tool
/// said it waited on a file lock. A part is `null` when the target did no work of that kind or
/// nothing measured it, never 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Phases {
    pub build_ms: Option<u64>,
    pub build_cpu_ms: Option<u64>,
    pub test_ms: Option<u64>,
    pub lock_wait_ms: Option<u64>,
}

impl Phases {
    pub(crate) fn of(t: &TargetReport) -> Self {
        let p = t.phases;
        Self {
            build_ms: p.build.map(millis),
            build_cpu_ms: p.build.and(t.busy).map(|busy| millis(busy.build_cpu)),
            test_ms: p.test.map(millis),
            lock_wait_ms: p.lock_wait.map(millis),
        }
    }

    /// Those of a report. `None`, unknown, for one that has no `phases` object.
    pub(crate) fn read(phases: &Value) -> Option<Self> {
        phases.is_object().then(|| Self {
            build_ms: phases["build_ms"].as_u64(),
            build_cpu_ms: phases["build_cpu_ms"].as_u64(),
            test_ms: phases["test_ms"].as_u64(),
            lock_wait_ms: phases["lock_wait_ms"].as_u64(),
        })
    }

    fn and(self, other: Self) -> Self {
        let sum = |a: Option<u64>, b: Option<u64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.saturating_add(b)),
            (one, other) => one.or(other),
        };
        Self {
            build_ms: sum(self.build_ms, other.build_ms),
            build_cpu_ms: sum(self.build_cpu_ms, other.build_cpu_ms),
            test_ms: sum(self.test_ms, other.test_ms),
            lock_wait_ms: sum(self.lock_wait_ms, other.lock_wait_ms),
        }
    }
}

/// Several targets' or parts' phases summed, each for itself. One is `null` when none had it, and
/// `build_cpu_ms` is `null` too when one that built has none, because the sum would leave its CPU
/// out. The whole sum is unknown when those of one of them are, because every phase would leave its
/// time out.
pub(crate) fn summed(all: impl IntoIterator<Item = Option<Phases>>) -> Option<Phases> {
    let all: Vec<Phases> = all.into_iter().collect::<Option<_>>()?;
    let unmeasured = |p: &Phases| p.build_ms.is_some() && p.build_cpu_ms.is_none();
    let cpu_unknown = all.iter().any(unmeasured);
    let mut sum = all.into_iter().fold(Phases::default(), Phases::and);
    if cpu_unknown {
        sum.build_cpu_ms = None;
    }
    Some(sum)
}

/// The run's `phases`: the phases of its targets that ran, summed. A target that never started
/// (`wall_ms` 0) adds nothing. The run's are `null`, unknown, when a target has no `wall_ms`, or
/// ran and has no `phases` object, because the sum would leave its time out.
pub(crate) fn of_run(targets: &Value) -> Value {
    let mut ran = Vec::new();
    for target in targets.as_array().into_iter().flatten() {
        let Some(wall_ms) = target["wall_ms"].as_f64() else {
            return Value::Null;
        };
        if wall_ms > 0.0 {
            ran.push(Phases::read(&target["phases"]));
        }
    }
    json!(summed(ran))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_exec::process::writes::Usage;
    use fastgate_run::TargetStatus;

    fn measured() -> TargetReport {
        TargetReport {
            wall: std::time::Duration::from_millis(1_250),
            writes: Ok(Usage {
                bytes: 0,
                source: "getrusage",
            }),
            ..TargetReport::unmeasured("api", TargetStatus::Passed, "/l".into(), "test fixture")
        }
    }

    #[test]
    fn a_target_shows_its_phases_and_null_for_work_it_did_not_do() {
        use fastgate_run::process::busy::Busy;
        use std::time::Duration;
        let mut target = measured();
        assert_eq!(
            json!(Phases::of(&target)),
            json!({"build_ms": null, "build_cpu_ms": null, "test_ms": null, "lock_wait_ms": null})
        );
        target.phases = fastgate_run::process::Phases {
            build: Some(Duration::from_millis(900)),
            test: Some(Duration::from_millis(2_000)),
            lock_wait: Some(Duration::from_millis(400)),
            jobs: None,
        };
        assert_eq!(
            Phases::of(&target).build_cpu_ms,
            None,
            "no cgroup measured the build"
        );
        target.busy = Some(Busy {
            cpu: Duration::from_millis(4_100),
            waiting: Duration::from_millis(500),
            build_cpu: Duration::from_millis(1_700),
        });
        assert_eq!(
            json!(Phases::of(&target)),
            json!({"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400})
        );
    }

    fn sum<const N: usize>(all: [&Value; N]) -> Value {
        json!(summed(all.map(Phases::read)))
    }

    #[test]
    fn summed_phases_add_what_each_target_has_and_never_understate_build_cpu() {
        let built =
            json!({"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400});
        let command =
            json!({"build_ms": null, "build_cpu_ms": null, "test_ms": null, "lock_wait_ms": null});
        let unmeasured =
            json!({"build_ms": 100, "build_cpu_ms": null, "test_ms": 50, "lock_wait_ms": 0});
        assert_eq!(
            sum([&built, &command]),
            json!({"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400})
        );
        assert_eq!(
            sum([&built, &unmeasured]),
            json!({"build_ms": 1_000, "build_cpu_ms": null, "test_ms": 2_050, "lock_wait_ms": 400})
        );
        assert_eq!(sum([&command]), command);
    }

    #[test]
    fn one_unknown_phases_object_makes_the_whole_sum_unknown_never_low() {
        let built =
            json!({"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400});
        assert_eq!(sum([&built, &Value::Null]), Value::Null);
        assert_eq!(sum([&Value::Null, &built]), Value::Null);
    }

    #[test]
    fn the_run_sums_the_targets_that_ran_and_is_unknown_when_one_of_them_is() {
        let built = json!({"name": "api", "wall_ms": 3_000.0,
            "phases": {"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400}});
        let never = json!({"name": "lint", "status": "not_run", "wall_ms": 0});
        assert_eq!(
            of_run(&json!([built, never])),
            json!({"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400})
        );
        // A split target that lost a part's report ran, but its phases are unknown.
        let lost = json!({"name": "suite", "wall_ms": 10_000.0, "phases": null});
        assert_eq!(of_run(&json!([built, never, lost])), Value::Null);
        let unclocked = json!({"name": "e2e", "phases": null});
        assert_eq!(of_run(&json!([built, unclocked])), Value::Null);
        assert_eq!(
            of_run(&json!([])),
            json!({"build_ms": null, "build_cpu_ms": null, "test_ms": null, "lock_wait_ms": null})
        );
    }
}
