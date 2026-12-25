//! The least memory a run with containers starts on.
use super::Budget;
use crate::commands::resources::pools::require_room;
use fastgate_base::RunId;
use fastgate_queue::history::{Measured, MeasuredRun, WorkloadHistory};
use fastgate_queue::launch::Interrupt;
use fastgate_queue::{Ended, Finished, Lease, Probe, Queue, Store};
use fastgate_schedule::schedule::{Reason, Verdict};
use fastgate_schedule::{Ask, Class, Limits, Machine, Request, Wait};
use fastgate_workspace::config::{Find, LoadOptions, Loaded};
use std::fs;
use std::sync::atomic::Ordering;
use std::time::Instant;

const GIB: u64 = 1 << 30;
const FLOOR: u64 = 3 * GIB / 2;
const RUST: &str = "runner='rust'\nlib=true";
const PYTEST: &str = "runner='pytest'";
const COMMAND: &str = "runner='command'\ncommand=['true']";
const OWN: &str = "";
const SHARED: &str = "share: run\n";
const KEPT: &str = "share: run\nprepare: [{run: ['true']}]\nrelease: [{run: ['true']}]\n";

struct Fixture {
    loaded: Loaded,
    queue: Queue,
    /// The most threads the run can use.
    threads: u32,
    _dir: tempfile::TempDir,
}

impl Fixture {
    /// One target `t` beside one container of `gib` GiB, on a machine with 64 GiB.
    fn new(runner: &str, share: &str, gib: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for folder in ["boundaries", "resources"] {
            fs::create_dir_all(root.join(".fastgate").join(folder)).unwrap();
        }
        fs::write(root.join("fastgate.toml"), "").unwrap();
        let file = format!(
            "{share}memory: {gib}GiB\ninputs: []\nstart: [{{run: ['true']}}]\n\
             ready: [{{run: ['true']}}]\nstop: []\n"
        );
        fs::write(root.join(".fastgate/resources/store.yaml"), file).unwrap();
        let boundary = format!("paths=['**']\n[target.t]\n{runner}\nresources=['store']\n");
        fs::write(root.join(".fastgate/boundaries/api.toml"), boundary).unwrap();
        let mut options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
        options.home = Some(root.join("home"));
        let loaded = fastgate_workspace::config::load(&options).unwrap();
        let store = Store::at(&root.join("queue")).unwrap();
        let mut queue = Queue::new(store, Limits::test_defaults());
        queue.scopes = false;
        queue.cgroups.clear();
        queue.probe = Probe::Fixed(Machine::fixed(16, 64 * GIB, 64 * GIB));
        Self {
            loaded,
            queue,
            threads: 1,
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
            ask: Ask::resources(self.threads, 1),
            cap: Default::default(),
            expected_ms: None,
            pace: None,
            builds: None,
            checkout_cap: Default::default(),
        };
        self.queue.size_first(&mut request).unwrap();
        let history = self.queue.size_from_history(&mut request, "work").unwrap();
        let names = ["t".to_owned()];
        let past = Some(&history);
        require_room(
            &self.loaded,
            &names,
            None,
            false,
            past,
            &mut request,
            &self.queue,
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
    };
    MeasuredRun::judged(&finished, 0).unwrap()
}

/// The run asks for 12 GiB, and three quarters of that leave a Rust target beside its container
/// less than one compiler job takes, so it could only stop.
#[test]
fn a_run_with_a_container_waits_until_its_runner_can_do_something() {
    for share in [OWN, SHARED] {
        let mut run = Fixture::new(RUST, share, 8);
        for (free, answer) in [
            (9 * GIB, (Some(10 * GIB), None)),
            (10 * GIB - 1, (Some(10 * GIB), None)),
            (10 * GIB, (None, Some(10 * GIB))),
        ] {
            assert_eq!(run.offered(64 * GIB, free), answer, "{share:?} {free}");
        }
        // Nothing says what a command takes.
        let mut run = Fixture::new(COMMAND, share, 8);
        let answer = (None, Some(9 * GIB));
        assert_eq!(run.offered(64 * GIB, 9 * GIB), answer);
    }
}

/// Only a Rust target compiles. One pytest process takes 1 GiB.
#[test]
fn a_pytest_run_waits_beside_its_container_for_one_process_only() {
    for share in [OWN, SHARED] {
        let mut run = Fixture::new(PYTEST, share, 12);
        let (starts, waits) = ((None, Some(13 * GIB)), (Some(13 * GIB), None));
        assert_eq!(run.offered(64 * GIB, 13 * GIB), starts, "{share:?}");
        assert_eq!(run.offered(64 * GIB, 13 * GIB - 1), waits, "{share:?}");
        let mut run = Fixture::new(RUST, share, 12);
        let waits = (Some(14 * GIB), None);
        assert_eq!(run.offered(64 * GIB, 13 * GIB), waits, "{share:?}");
    }
}

/// The machine may never give the container and a compiler job. Waiting for them would only end
/// later.
#[test]
fn a_run_does_not_wait_for_a_runner_the_machine_can_never_fund() {
    let mut run = Fixture::new(RUST, OWN, 8);
    let total = 12 * GIB;
    assert!(run.offered(total, 9 * GIB).1.is_some());
}

/// What a run used, and the cap that stopped one, are the runner's alone, so the container comes on
/// top. Only the container's own part outlasts the wait for them.
#[test]
fn what_earlier_runs_show_is_kept_beside_the_container() {
    // There a container shares the run's own cap, so the cap of a stopped run counted it already.
    if fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
        return;
    }
    for (share, stops) in [(OWN, true), (SHARED, true), (KEPT, true), (OWN, false)] {
        let mut run = Fixture::new(COMMAND, share, 4);
        let (_, history) = run.sized();
        if stops {
            history.stopped(8 * GIB, false, None).unwrap();
        } else {
            history.record_whole(used(8 * GIB), None).unwrap();
        }
        for free in [11 * GIB, 12 * GIB - 1, 12 * GIB] {
            let waits = (free < 12 * GIB).then_some(12 * GIB);
            // An ask with a kept service gets no less than it asks for.
            let starts = share != KEPT || waits.is_none();
            let offered = run.offered(64 * GIB, free);
            let answer = (waits, starts.then_some(free));
            assert_eq!(offered, answer, "{share:?} {stops} {free}");
        }
    }
}

/// Each case starts its own container. The run waits for the first alone, and gets as many as its
/// threads and its memory hold, each with room for the case itself.
#[test]
fn a_run_starts_with_one_case_and_funds_more_from_what_it_gets() {
    let cases = |runner, share, gib, (total, free)| {
        let mut run = Fixture::new(runner, share, gib);
        run.threads = 16;
        run.queue.probe = Probe::Fixed(Machine::fixed(16, total, free + FLOOR));
        let lease = run.queue.admit(run.sized().0, Wait::No, &mut |_| {});
        let lease = lease.unwrap();
        let budget = Budget::selected(&run.loaded, &["t".to_owned()], None).unwrap();
        let split = budget.share(&lease, 0).unwrap();
        let (runner, copies) = (lease.memory() - split.bytes, split.case_copies.get());
        lease.release().unwrap();
        assert_eq!(
            split.bytes,
            u64::from(copies) * gib * GIB,
            "all are paid for"
        );
        (copies, runner / GIB)
    };
    let all = (256 * GIB, 256 * GIB);
    let files = "runner='command'\nper-file={files=['*'],command=['true','{file}']}";
    // The machine keeps a quarter of its 16 threads free.
    assert_eq!(cases(RUST, OWN, 1, all), (12, 24), "one for each thread");
    assert_eq!(cases(files, OWN, 1, all), (12, 24));
    assert_eq!(cases(files, OWN, 8, all), (7, 64), "half of the grant");
    let busy = |free| (64 * GIB, free * GIB);
    assert_eq!(
        cases(RUST, OWN, 1, busy(16)),
        (5, 8),
        "each with its process"
    );
    assert_eq!(
        cases(RUST, OWN, 8, busy(10)),
        (1, 2),
        "the least it starts on"
    );
    for (runner, share) in [
        (&*format!("{RUST}\nparallel=false"), OWN),
        (RUST, SHARED),
        (COMMAND, OWN),
    ] {
        assert_eq!(cases(runner, share, 1, all).0, 1, "{runner} {share}");
    }
}

/// A pool waits for a thread for each worker of its smallest size, where the run can ever get them.
/// Its workers are processes, so a smaller machine runs them on the threads it has.
#[test]
fn a_pool_waits_for_no_more_threads_than_the_run_can_get() {
    let mut run = Fixture::new(
        "runner='pytest'\nsplit=false",
        "copies: {min: 4, max: 9}\n",
        1,
    );
    for (threads, least) in [(1, 1), (2, 2), (16, 3)] {
        run.threads = threads;
        assert_eq!(run.sized().0.ask.threads_min, least, "{threads}");
    }
}
