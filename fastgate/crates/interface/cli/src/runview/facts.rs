//! What a target's report says of its waits and of what it used. This is the one place that takes
//! these facts from a run, writes them into a report, reads them back out of it, and joins those of
//! a target's parts, so that a new fact is a field here and nothing else.

use super::phases::Phases;
use fastgate_base::time::millis;
use fastgate_base::wait_for::WaitFor;
use fastgate_exec::process::writes::Usage;
use fastgate_run::session::TargetReport;
use serde_json::{Value, json};
use std::time::Duration;

/// `None` everywhere: nobody measured it, or it had no such wait. It is never 0 for that.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Facts {
    /// How long it stood in the run's own line before it started, and what for.
    in_run_queue: Option<(u64, Value)>,
    /// How long it waited for others while it ran and did nothing itself.
    pub others_wait_ms: Option<u64>,
    /// The waits that say more than a time, by the names of [`TOLD_WAITS`].
    told: [Option<Value>; TOLD_WAITS.len()],
    /// The builds of other targets that it used, each with what is known of it and how long this one
    /// waited for it.
    shared_builds: Vec<Value>,
    pub rebuilt: Vec<fastgate_base::rebuilt::Rebuilt>,
    /// Why its Cargo build kept its files out of RAM.
    pub ram_skipped: Option<String>,
    pub cpu_ms: Option<u64>,
    /// The time none of its processes used a CPU.
    pub waiting_ms: Option<u64>,
    pub phases: Option<Phases>,
    // A direct target already renders its own counter and precise reason. A
    // split target needs the observations from its independent workers.
    writes: Option<Result<Usage, &'static str>>,
}

/// The waits that are objects with a `waited_ms`. Of a target's parts, the longest one is shown.
const TOLD_WAITS: [&str; 3] = ["left_running", "start_wait", FILE_LOCK];

/// Seen by the run that watches a target's processes, so only it writes this one.
const FILE_LOCK: &str = "file_lock";

/// Written here for a build that had no folder in RAM, and by the account of the RAM cache for one
/// whose folder there stayed empty.
pub(crate) const RAM_SKIPPED: &str = "ram_skipped";

/// What a target's compilers wrote to its folder in RAM, by the account of the RAM cache.
pub(crate) const RAM_WRITE_BYTES: &str = "ram_write_bytes";

/// Whether the target did work of its own in this run.
pub(crate) fn worked(t: &TargetReport) -> bool {
    t.reused.is_none() && !t.wall.is_zero()
}

impl Facts {
    /// Those of a target of this run. `after`: another target of the run worked before it.
    pub(crate) fn of(t: &TargetReport, after: bool) -> Self {
        let ms = |wait: Duration| wait.as_millis() as u64;
        let reason = match after {
            true => WaitFor::Serial,
            false => WaitFor::Setup,
        };
        Self {
            in_run_queue: t.in_run_queue_ms.map(|ms| (ms, json!(reason.word()))),
            others_wait_ms: t.waits.others.map(ms),
            told: [
                t.left_running.as_ref().map(|left| json!(left)),
                t.start_wait.as_ref().map(|room| json!(room)),
                None,
            ],
            shared_builds: shared_build(t).into_iter().collect(),
            rebuilt: t.rebuilt.clone(),
            ram_skipped: (t.build_placement.ram_skipped())
                .filter(|_| worked(t))
                .map(str::to_owned),
            cpu_ms: t.busy.map(|busy| millis(busy.cpu)),
            waiting_ms: t.busy.map(|busy| millis(busy.waiting)),
            phases: Some(Phases::of(t)),
            writes: None,
        }
    }

    /// Those that a target of a report carries.
    pub(crate) fn read(target: &Value) -> Self {
        let ms = |key: &str| target[key].as_u64();
        Self {
            in_run_queue: ms("in_run_queue_ms")
                .map(|waited| (waited, target["in_run_queue_reason"].clone())),
            others_wait_ms: ms("others_wait_ms"),
            told: TOLD_WAITS.map(|key| Some(&target[key]).filter(|w| w.is_object()).cloned()),
            shared_builds: super::rows(target, "shared_builds").cloned().collect(),
            rebuilt: target
                .get("rebuilt")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            ram_skipped: target[RAM_SKIPPED].as_str().map(str::to_owned),
            cpu_ms: ms("cpu_ms"),
            waiting_ms: ms("waiting_ms"),
            phases: Phases::read(&target["phases"]),
            writes: usage(target).map(Ok),
        }
    }

    /// What it waited for, before and while it ran, and what its build did. What it did not have is
    /// left out.
    pub(crate) fn write_waits(&self, target: &mut Value) {
        if let Some((ms, reason)) = &self.in_run_queue {
            target["in_run_queue_ms"] = json!(ms);
            target["in_run_queue_reason"] = reason.clone();
        }
        if let Some(ms) = self.others_wait_ms {
            target["others_wait_ms"] = json!(ms);
        }
        for (key, wait) in TOLD_WAITS.iter().zip(&self.told) {
            if let Some(wait) = wait {
                target[*key] = wait.clone();
            }
        }
        if !self.rebuilt.is_empty() {
            target["rebuilt"] = json!(self.rebuilt);
        }
        if let Some(why) = &self.ram_skipped {
            target[RAM_SKIPPED] = json!(why);
        }
        if !self.shared_builds.is_empty() {
            target["shared_builds"] = json!(self.shared_builds);
        }
    }

    /// What it used in a wall time of `wall_ms`: its CPU time and the time none of its processes
    /// ran, and from them its effective width, the cores it kept busy on average, and its waiting
    /// share of the wall time. Each is `null` when nothing measured it.
    pub(crate) fn write_used(&self, target: &mut Value, wall_ms: f64) {
        let of_wall = |ms: u64| (wall_ms > 0.0).then(|| ms as f64 / wall_ms);
        let width = self.cpu_ms.and_then(of_wall);
        let waiting = self.waiting_ms.and_then(of_wall);
        target["cpu_ms"] = json!(self.cpu_ms);
        target["idle_ms"] = json!(self.waiting_ms);
        // Keep the original name for readers of earlier reports.
        target["waiting_ms"] = json!(self.waiting_ms);
        target["effective_width"] = json!(width.map(|w| round_to(w, 10.0)));
        target["waiting_share"] = json!(waiting.map(|w| round_to(w.min(1.0), 100.0)));
        target["phases"] = json!(self.phases);
        if let Some(writes) = self.writes {
            target["write_bytes"] = json!(writes.ok().map(|u| u.bytes));
            target["write_source"] = json!(writes.map_or("unknown", |u| u.source));
            target["write_reason"] = json!(writes.err());
        }
    }

    /// Those of a whole target whose parts ran side by side. No counter says when all of them
    /// waited, so that stays unknown, while their CPU times and their phases add up. `worked` are
    /// the parts that started one, `told` those that have a result. Without `all` of them, a sum
    /// would leave a part's time out, so there is none.
    pub(crate) fn joined(told: &[Self], worked: &[Self], all: bool) -> Self {
        let cpu: Option<Vec<u64>> = worked.iter().map(|part| part.cpu_ms).collect();
        let cpu = cpu.filter(|times| all && !times.is_empty());
        let phases = || super::phases::summed(worked.iter().map(|part| part.phases));
        let started = told.iter().filter_map(|part| part.in_run_queue.as_ref());
        let waited_ms = |wait: &&Value| wait["waited_ms"].as_u64();
        Self {
            // A split target starts when its first fresh part starts.
            in_run_queue: all
                .then(|| started.min_by_key(|(ms, _)| *ms).cloned())
                .flatten(),
            others_wait_ms: None,
            told: std::array::from_fn(|at| {
                let mut waits = told.iter().filter_map(|part| part.told[at].as_ref());
                match TOLD_WAITS[at] {
                    FILE_LOCK => waits.next().cloned(),
                    _ => waits.max_by_key(waited_ms).cloned(),
                }
            }),
            shared_builds: each_once(told.iter().flat_map(|part| &part.shared_builds)),
            rebuilt: told
                .iter()
                .flat_map(|part| part.rebuilt.iter().cloned())
                .collect(),
            ram_skipped: told.iter().find_map(|part| part.ram_skipped.clone()),
            cpu_ms: cpu.map(|times| times.into_iter().fold(0, u64::saturating_add)),
            waiting_ms: None,
            phases: all.then(phases).flatten(),
            writes: Some(part_writes(worked, all)),
        }
    }
}

fn usage(target: &Value) -> Option<Usage> {
    let source = match target["write_source"].as_str()? {
        "io.stat" => "io.stat",
        "getrusage" => "getrusage",
        "proc/self/io" => "proc/self/io",
        _ => return None,
    };
    let bytes = target["write_bytes"].as_u64()?;
    target["write_reason"]
        .is_null()
        .then_some(Usage { bytes, source })
}

fn part_writes(worked: &[Facts], all: bool) -> Result<Usage, &'static str> {
    if !all {
        return Err("a part stopped without a complete report");
    }
    let mut parts = worked
        .iter()
        .map(|p| p.writes.unwrap_or(Err("a part has no write counter")));
    let first = parts.next().ok_or("no part started")??;
    parts.try_fold(first, |sum, next| {
        sum.combine(next?)
            .ok_or("the parts used different write counters or the total overflowed")
    })
}

/// The build that `t` got from another target. One of its own parts is no other target.
fn shared_build(t: &TargetReport) -> Option<Value> {
    let shared = t.shared_build.as_ref()?;
    let made = shared.made.as_ref().filter(|made| made.made_by != t.name)?;
    let mut build = json!(made);
    build["waited_ms"] = json!(millis(shared.waited));
    Some(build)
}

/// `builds` without those that several parts used. The parts waited side by side, so the longest
/// wait is the target's.
fn each_once<'a>(builds: impl Iterator<Item = &'a Value>) -> Vec<Value> {
    let mut found: Vec<Value> = Vec::new();
    for build in builds {
        let is_it = |b: &&mut Value| ["made_by", "started_ms"].iter().all(|k| b[*k] == build[*k]);
        let waited = |b: &Value| b["waited_ms"].as_u64();
        match found.iter_mut().find(is_it) {
            Some(known) if waited(known) < waited(build) => *known = build.clone(),
            Some(_) => {}
            None => found.push(build.clone()),
        }
    }
    found
}

fn round_to(x: f64, per: f64) -> f64 {
    (x * per).round() / per
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(by: &str, waited_ms: u64) -> Value {
        json!({"made_by": by, "started_ms": 3, "waited_ms": waited_ms})
    }

    fn told() -> Value {
        json!({
            "in_run_queue_ms": 9, "in_run_queue_reason": "memory",
            "others_wait_ms": 7,
            "left_running": {"waited_ms": 3}, "start_wait": {"waited_ms": 2},
            "file_lock": {"holder": 1},
            "ram_skipped": "the budget is full",
            "shared_builds": [build("one", 14)],
            "cpu_ms": 250, "idle_ms": 30, "waiting_ms": 30, "effective_width": 2.5,
            "waiting_share": 0.3,
            "phases": {"build_ms": 1, "build_cpu_ms": 2, "test_ms": 3, "lock_wait_ms": 4},
        })
    }

    fn written(facts: &Facts) -> Value {
        let mut doc = json!({});
        facts.write_waits(&mut doc);
        facts.write_used(&mut doc, 100.0);
        doc
    }

    #[test]
    fn a_report_gives_back_every_fact_that_was_written_into_it() {
        assert_eq!(
            written(&Facts::read(&told())).to_string(),
            told().to_string()
        );
        let nothing = json!({
            "cpu_ms": null, "idle_ms": null, "waiting_ms": null, "effective_width": null,
            "waiting_share": null, "phases": null,
        });
        assert_eq!(written(&Facts::read(&json!({}))), nothing, "never 0");
    }

    #[test]
    fn parts_show_the_first_start_the_longest_wait_and_the_sums() {
        let one = Facts::read(&told());
        let mut other = told();
        other["in_run_queue_ms"] = json!(4);
        other["in_run_queue_reason"] = json!("threads");
        other["start_wait"] = json!({"waited_ms": 8});
        other["file_lock"] = json!({"holder": 2});
        other["shared_builds"] = json!([build("one", 20), build("two", 1)]);
        let parts = [one, Facts::read(&other), Facts::default()];
        let joined = written(&Facts::joined(&parts, &parts[..2], true));
        let whole = json!({
            "in_run_queue_ms": 4, "in_run_queue_reason": "threads",
            "left_running": {"waited_ms": 3}, "start_wait": {"waited_ms": 8},
            "file_lock": {"holder": 1},
            "ram_skipped": "the budget is full",
            "shared_builds": [build("one", 20), build("two", 1)],
            "cpu_ms": 500, "idle_ms": null, "waiting_ms": null, "effective_width": 5.0,
            "waiting_share": null,
            "phases": {"build_ms": 2, "build_cpu_ms": 4, "test_ms": 6, "lock_wait_ms": 8},
            "write_bytes": null, "write_source": "unknown", "write_reason": "a part has no write counter",
        });
        assert_eq!(joined, whole);
        let lost = written(&Facts::joined(&parts, &parts[..2], false));
        assert!(
            lost["cpu_ms"].is_null() && lost["phases"].is_null(),
            "{lost}"
        );
        let unmeasured = written(&Facts::joined(&parts, &parts, true));
        assert!(unmeasured["cpu_ms"].is_null() && unmeasured["phases"].is_null());
    }
}
