//! The `phases` object of a target and of a run in `run --json`: where the time went, as the
//! runners timed it.

use fastgate_base::time::millis;
use fastgate_run::session::TargetReport;
use serde_json::{Value, json};

/// Where a target's time went, as its runner timed it: the build calls' wall time and the CPU
/// its cgroup charged while they ran, the span of its test processes, and the time its build tool
/// said it waited on a file lock. A part is `null` when the target did no work of that kind or
/// nothing measured it, never 0.
pub(crate) fn of(t: &TargetReport) -> Value {
    let p = t.phases;
    let build_cpu = p.build.and(t.busy).map(|busy| millis(busy.build_cpu));
    json!({
        "build_ms": p.build.map(millis),
        "build_cpu_ms": build_cpu,
        "test_ms": p.test.map(millis),
        "lock_wait_ms": p.lock_wait.map(millis),
    })
}

/// The keys of a `phases` object, in its order.
const KEYS: [&str; 4] = ["build_ms", "build_cpu_ms", "test_ms", "lock_wait_ms"];

/// Several targets' or parts' `phases` summed, key by key. A key is `null` when none had it, and
/// `build_cpu_ms` is `null` too when one that built has none, because the sum would leave its CPU
/// out. The whole sum is `null`, unknown, when one of them has no `phases` object, because every
/// key would leave its time out.
pub(crate) fn summed<'a>(all: impl IntoIterator<Item = &'a Value>) -> Value {
    let mut sum = serde_json::Map::new();
    let mut cpu_unknown = false;
    for phases in all {
        if !phases.is_object() {
            return Value::Null;
        }
        if phases["build_ms"].is_u64() && !phases["build_cpu_ms"].is_u64() {
            cpu_unknown = true;
        }
        for key in KEYS {
            if let Some(ms) = phases[key].as_u64() {
                let total = sum.get(key).and_then(Value::as_u64).unwrap_or(0);
                sum.insert(key.into(), json!(total.saturating_add(ms)));
            }
        }
    }
    if cpu_unknown {
        sum.remove("build_cpu_ms");
    }
    let mut out = serde_json::Map::new();
    for key in KEYS {
        out.insert(key.into(), sum.remove(key).unwrap_or(Value::Null));
    }
    Value::Object(out)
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
            ran.push(&target["phases"]);
        }
    }
    summed(ran)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_exec::process::writes::Usage;
    use fastgate_run::TargetStatus;

    fn measured() -> TargetReport {
        TargetReport {
            reused: None,
            build_mode: None,
            shared_build: None,
            binaries: Vec::new(),
            stale_guard: None,
            compiled_inputs: None,
            name: "api".into(),
            status: TargetStatus::Passed,
            cases: Vec::new(),
            skipped: 0,
            diagnostics: Vec::new(),
            filter_missed: false,
            tool: None,
            filterable: true,
            wall: std::time::Duration::from_millis(1_250),
            peak_bytes: None,
            build_placement: fastgate_run::placement::Placement::Disk("test fixture".into()),
            writes: Ok(Usage {
                bytes: 0,
                source: "getrusage",
            }),
            peak_scope: "none",
            busy: None,
            phases: Default::default(),
            log: "/l".into(),
            parts: Vec::new(),
        }
    }

    #[test]
    fn a_target_shows_its_phases_and_null_for_work_it_did_not_do() {
        use fastgate_run::process::{Phases, busy::Busy};
        use std::time::Duration;
        let mut target = measured();
        assert_eq!(
            of(&target),
            json!({"build_ms": null, "build_cpu_ms": null, "test_ms": null, "lock_wait_ms": null})
        );
        target.phases = Phases {
            build: Some(Duration::from_millis(900)),
            test: Some(Duration::from_millis(2_000)),
            lock_wait: Some(Duration::from_millis(400)),
        };
        assert_eq!(
            of(&target)["build_cpu_ms"],
            Value::Null,
            "no cgroup measured the build"
        );
        target.busy = Some(Busy {
            cpu: Duration::from_millis(4_100),
            waiting: Duration::from_millis(500),
            build_cpu: Duration::from_millis(1_700),
        });
        assert_eq!(
            of(&target),
            json!({"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400})
        );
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
            summed([&built, &command]),
            json!({"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400})
        );
        assert_eq!(
            summed([&built, &unmeasured]),
            json!({"build_ms": 1_000, "build_cpu_ms": null, "test_ms": 2_050, "lock_wait_ms": 400})
        );
        assert_eq!(summed([&command]), command);
    }

    #[test]
    fn one_unknown_phases_object_makes_the_whole_sum_unknown_never_low() {
        let built =
            json!({"build_ms": 900, "build_cpu_ms": 1_700, "test_ms": 2_000, "lock_wait_ms": 400});
        assert_eq!(summed([&built, &Value::Null]), Value::Null);
        assert_eq!(summed([&Value::Null, &built]), Value::Null);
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
