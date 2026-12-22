//! The least memory a run with containers starts on.
use crate::commands::db::workers::require_room;
use fastgate_base::RunId;
use fastgate_queue::history::{Measured, MeasuredRun, WorkloadHistory};
use fastgate_queue::{Ended, Finished, Probe, Queue, Store};
use fastgate_schedule::schedule::{Reason, Verdict};
use fastgate_schedule::{Ask, Class, Limits, Machine, Request, Wait};
use fastgate_workspace::config::{Find, LoadOptions, Loaded};
use std::fs;
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;
const FLOOR: u64 = 3 * GIB / 2;
const RUST: &str = "runner='rust'\nlib=true";
const COMMAND: &str = "runner='command'\ncommand=['true']";
const OWN: &str = "";
const SHARED: &str = "share: run\n";
const KEPT: &str = "share: run\nprepare: [{run: ['true']}]\nrelease: [{run: ['true']}]\n";

struct Fixture {
    loaded: Loaded,
    queue: Queue,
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
            memory_estimate: None,
            pace: None,
            checkout_cap: Default::default(),
        };
        self.queue.size_first(&mut request, u64::MAX).unwrap();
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

    /// The memory the run gets with `free` bytes above the floor of a machine with `total`, or
    /// the memory it waits for.
    fn offered(&mut self, total: u64, free: u64) -> Result<u64, u64> {
        self.queue.probe = Probe::Fixed(Machine::fixed(16, total, free + FLOOR));
        let mut waits = None;
        let short = Wait::Until(Instant::now() + Duration::from_millis(150));
        let lease = self
            .queue
            .admit(self.sized().0, short, &mut |verdict| match verdict {
                Verdict::Waits {
                    reason: Reason::Floor { need, .. },
                    ..
                } => waits = Some(*need),
                other => panic!("{other:?}"),
            });
        match lease {
            Ok(lease) => {
                let memory = lease.memory();
                lease.release().unwrap();
                Ok(memory)
            }
            Err(_) => Err(waits.expect("it waits for memory")),
        }
    }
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
            (9 * GIB, Err(10 * GIB)),
            (10 * GIB - 1, Err(10 * GIB)),
            (10 * GIB, Ok(10 * GIB)),
        ] {
            assert_eq!(run.offered(64 * GIB, free), answer, "{share:?} {free}");
        }
        // Nothing says what a command takes.
        let mut run = Fixture::new(COMMAND, share, 8);
        assert_eq!(run.offered(64 * GIB, 9 * GIB), Ok(9 * GIB));
    }
}

/// The machine may never give the container and a compiler job. Waiting for them would only end
/// later.
#[test]
fn a_run_does_not_wait_for_a_runner_the_machine_can_never_fund() {
    let mut run = Fixture::new(RUST, OWN, 8);
    let total = 12 * GIB;
    assert!(run.offered(total, 9 * GIB).is_ok());
}

/// What a run used, and the cap that stopped one, are the runner's alone, so the container comes on
/// top.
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
            history.record_stop(8 * GIB).unwrap();
        } else {
            history.record_whole(used(8 * GIB)).unwrap();
        }
        for (free, answer) in [
            (11 * GIB, Err(12 * GIB)),
            (12 * GIB - 1, Err(12 * GIB)),
            (12 * GIB, Ok(12 * GIB)),
        ] {
            let offered = run.offered(64 * GIB, free);
            assert_eq!(offered, answer, "{share:?} {stops} {free}");
        }
    }
}
