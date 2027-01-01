//! The least memory a run with containers starts on.
use super::super::require_room;
use super::files::{COMMAND, Kind, PYTEST, RUST, WATCHED, project};
use fastgate_base::RunId;
use fastgate_queue::history::WorkloadHistory;
use fastgate_queue::launch::Interrupt;
use fastgate_queue::{Lease, Probe, Queue, Store};
use fastgate_schedule::schedule::{Reason, Verdict};
use fastgate_schedule::{Ask, Class, Limits, Machine, Request, Wait};
use fastgate_workspace::config::Loaded;
use std::sync::atomic::Ordering;
use std::time::Instant;

const GIB: u64 = 1 << 30;
const FLOOR: u64 = 3 * GIB / 2;
struct Fixture {
    loaded: Loaded,
    queue: Queue,
    _dir: tempfile::TempDir,
}

impl Fixture {
    /// The check `api.t` beside one service of `gib` GiB, on a machine with 64 GiB.
    fn new(kind: Kind, service: &str, gib: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let checks: [(&str, &[&str]); 1] = [("t", &["db"])];
        let memory = format!("{gib}GiB");
        let loaded = project(root, &memory, &[("db", service)], (kind, &checks));
        let store = Store::at(&root.join("queue")).unwrap();
        let mut queue = Queue::new(store, Limits::test_defaults());
        queue.scopes = false;
        queue.cgroups.clear();
        queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
        Self {
            loaded,
            queue,
            _dir: dir,
        }
    }

    /// The run as `fastgate run` sizes it, and the history it is sized from.
    fn sized(&self) -> (Request, WorkloadHistory) {
        let mut request = Request {
            run: RunId::generate(),
            worktree: self.loaded.root.clone(),
            project: "p".into(),
            target: "t".into(),
            class: Class::Suite,
            ask: Ask::resources(1, 1),
            cap: Default::default(),
            expected_ms: None,
            pace: None,
            builds: None,
            checkout_cap: Default::default(),
        };
        self.queue.size_first(&mut request).unwrap();
        let history = self.queue.size_from_history(&mut request, "work").unwrap();
        let names = ["api.t".to_owned()];
        require_room(
            &self.loaded,
            &names,
            None,
            &mut request,
            &self.queue,
            Some(&history),
        )
        .unwrap();
        (request, history)
    }

    /// With `free` bytes above the floor of a machine with `total`: the memory the run waits for at
    /// first, if it waits, and the memory it starts with once it waits no more, or `None` when it
    /// never starts on so little.
    fn offered(&mut self, total: u64, free: u64) -> (Option<u64>, Option<u64>) {
        self.queue.probe = Probe::Fixed(Machine::fixed(16, total, free + FLOOR));
        match self.first_wait() {
            Err(starts) => (None, Some(starts)),
            // A run that may not wait is where one that waited stands at the end of its patience.
            Ok(need) => {
                let lease = self.queue.admit(self.sized().0, Wait::No, &mut |_| {}).ok();
                (Some(need), lease.map(released))
            }
        }
    }

    /// The memory that a run with time to spare waits for, or the memory that it starts with at
    /// once. Its first wait ends it, so no answer depends on how fast this machine is.
    fn first_wait(&self) -> Result<u64, u64> {
        let (stop, mut need) = (Interrupt::manual(), None);
        let spare = Wait::Until(Instant::now() + self.queue.limits.starve_after * 4);
        let mut waits = |verdict: &Verdict| match verdict {
            Verdict::Waits {
                reason: Reason::Floor { need: floor, .. },
                ..
            } => {
                need = need.or(Some(*floor));
                stop.flag().store(true, Ordering::Relaxed);
            }
            other => panic!("{other:?}"),
        };
        let request = self.sized().0;
        match self.queue.admit_observed(request, spare, &stop, &mut waits) {
            Ok(lease) => {
                assert_eq!(need, None, "it waited and started all the same");
                Err(released(lease))
            }
            Err(end) => need.ok_or_else(|| panic!("{end}")),
        }
    }
}

/// Ends `lease`, and says how much memory it had.
fn released(lease: Lease) -> u64 {
    let memory = lease.memory();
    lease.release().unwrap();
    memory
}

/// The run asks for 12 GiB, and three quarters of that leave a Rust target beside its container
/// less than one compiler job takes, so it could only stop.
#[test]
fn a_run_with_a_container_waits_until_its_runner_can_do_something() {
    let mut run = Fixture::new(RUST, WATCHED, 8);
    for (free, answer) in [
        (9 * GIB, (Some(10 * GIB), None)),
        (10 * GIB - 1, (Some(10 * GIB), None)),
        (10 * GIB, (None, Some(10 * GIB))),
    ] {
        assert_eq!(run.offered(64 * GIB, free), answer, "{free}");
    }
    // Nothing says what a command takes.
    let mut run = Fixture::new(COMMAND, WATCHED, 8);
    let answer = (None, Some(9 * GIB));
    assert_eq!(run.offered(64 * GIB, 9 * GIB), answer);
}

/// Only a Rust target compiles. One pytest process takes 1 GiB.
#[test]
fn a_pytest_run_waits_beside_its_container_for_one_process_only() {
    let mut run = Fixture::new(PYTEST, WATCHED, 12);
    let (starts, waits) = ((None, Some(13 * GIB)), (Some(13 * GIB), None));
    assert_eq!(run.offered(64 * GIB, 13 * GIB), starts);
    assert_eq!(run.offered(64 * GIB, 13 * GIB - 1), waits);
    let mut run = Fixture::new(RUST, WATCHED, 12);
    let waits = (Some(14 * GIB), None);
    assert_eq!(run.offered(64 * GIB, 13 * GIB), waits);
}

/// The machine may never give the container and a compiler job. Waiting for them would only end
/// later.
#[test]
fn a_run_does_not_wait_for_a_runner_the_machine_can_never_fund() {
    let mut run = Fixture::new(RUST, WATCHED, 8);
    let total = 12 * GIB;
    assert!(run.offered(total, 9 * GIB).1.is_some());
}

#[cfg(all(test, target_os = "linux"))]
mod linux {
    use super::super::files::linux::{KEPT, in_its_own_home};
    use super::*;
    use fastgate_queue::history::{Measured, MeasuredRun};
    use fastgate_queue::{Ended, Finished};

    /// A run that ended well and used `peak` bytes.
    fn used(peak: u64) -> MeasuredRun {
        let finished = Finished {
            ended: Ended::Exited(Default::default()),
            wall_ms: 1,
            left: 0,
            measured: Some(Measured {
                at_ms: 1,
                wall_ms: 1,
                cpu_usec: None,
                peak,
            }),
            cap_at_peak: None,
            hard_memory_limit: false,
            memory_max_events: 0,
            kernel_memory_peak: None,
            write_cap: None,
            handoff_wait: None,
            temp: None,
            unmeasured: None,
            disk_low: None,
            ledger_warning: None,
        };
        MeasuredRun::judged(&finished, 0).unwrap()
    }

    /// A 12 GiB ask can start with 10.5 GiB above the machine floor. The service keeps
    /// its full 8 GiB and a compiler must still fit, even when the run cannot wait.
    #[test]
    fn a_kept_service_leaves_room_for_one_job_on_a_smaller_grant() {
        let test = "start::linux::a_kept_service_leaves_room_for_one_job_on_a_smaller_grant";
        if !in_its_own_home(test) {
            return;
        }
        let mut run = Fixture::new(RUST, KEPT, 8);
        let (request, _) = run.sized();
        assert_eq!(request.ask.memory, 12 * GIB);
        assert_eq!(request.ask.external_minimum(), 8 * GIB);
        let available = 12 * GIB - FLOOR;
        assert_eq!(run.offered(64 * GIB, available), (None, Some(available)));
        let least = 10 * GIB;
        assert_eq!(run.offered(64 * GIB, least), (None, Some(least)));
        assert_eq!(run.offered(64 * GIB, least - 1), (Some(least), None));

        // A smaller service still leaves the usual three-quarter floor in force.
        let mut run = Fixture::new(PYTEST, KEPT, 4);
        assert_eq!(run.offered(64 * GIB, 6 * GIB), (None, Some(6 * GIB)));
        assert_eq!(run.offered(64 * GIB, 6 * GIB - 1).1, None);
    }

    /// What a run used, and the cap that stopped one, are the runner's alone, so the container
    /// comes on top. Only the container's own part outlasts the wait for them.
    #[test]
    fn what_earlier_runs_show_is_kept_beside_the_container() {
        if !in_its_own_home("start::linux::what_earlier_runs_show_is_kept_beside_the_container") {
            return;
        }
        for (service, stops) in [(WATCHED, true), (KEPT, true), (WATCHED, false)] {
            let mut run = Fixture::new(COMMAND, service, 4);
            let (_, history) = run.sized();
            if stops {
                history.stopped(8 * GIB, false, None).unwrap();
            } else {
                history.record_whole(used(8 * GIB), None).unwrap();
            }
            for free in [11 * GIB, 12 * GIB - 1, 12 * GIB] {
                let waits = (free < 12 * GIB).then_some(12 * GIB);
                // An unknown-size command beside a kept service needs the full ask.
                let starts = service != KEPT || waits.is_none();
                let offered = run.offered(64 * GIB, free);
                let answer = (waits, starts.then_some(free));
                assert_eq!(offered, answer, "{service} {stops} {free}");
            }
        }
    }
}
