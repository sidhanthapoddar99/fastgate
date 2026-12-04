//! A project that declares a hook, and a private queue whose launcher is this test binary.

use super::super::super::plan::Mode;
use super::super::{Hook, payload};
use crate::frame::spec::Outcome;
use fastgate_config::{Find, LoadOptions, Loaded};
use fastgate_queue::launch::Interrupt;
use fastgate_queue::machine::{Machine, procs};
use fastgate_queue::model::{Amount, TempLimits};
use fastgate_queue::{
    Ask, Cap, Class, Lease, Limits, Priority, Probe, Queue, Request, RunId, Store, Wait,
};
use rustix::fd::OwnedFd;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const DISPATCH: &str = "gate-check-payload-launcher";
const HELPER: &str = "commands::gate::check_hook::tests::launcher";

/// Runs fastgate's launcher when this binary is started as one.
pub(super) fn dispatch() {
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|arg| arg == DISPATCH) {
        std::process::exit(fastgate_queue::launch::launcher(&args[at + 1..]));
    }
}

/// One payload test at a time in this process, because the interrupt test signals the process.
pub(super) fn serial() -> MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the hook wrote, without the lines the stand-in launcher's test harness printed first: the
/// harness announces its one test on the output that the launcher, and the payload's handoff,
/// pass on to the hook.
pub(super) fn hook_output(log: &str) -> &str {
    log.trim_start_matches("\nrunning 1 test\n")
}

pub(super) struct Fixture {
    dir: tempfile::TempDir,
    loaded: Loaded,
    queue: Queue,
}

pub(super) struct Ran {
    pub(super) outcome: Outcome,
    pub(super) elapsed: Duration,
    pub(super) run: RunId,
}

impl Fixture {
    /// A project in `work/` whose config holds `hook`, and a private queue beside it.
    pub(super) fn new(hook: &str) -> Self {
        let dir = tempfile::tempdir().expect("fixture folder");
        let work = dir.path().join("work");
        fs::create_dir(&work).expect("project folder");
        let config = format!("{hook}\n[target.t]\nrunner = 'command'\ncommand = ['true']\n");
        fs::write(work.join("fastgate.toml"), config).expect("project config");
        let loaded = fastgate_config::load(&LoadOptions::files_only(Find::File(
            work.join("fastgate.toml"),
        )))
        .expect("the fixture config loads");
        let queue = queue(dir.path());
        Self { dir, loaded, queue }
    }

    pub(super) fn root(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    pub(super) fn write(&self, path: &str, text: &str) {
        fs::write(self.root().join(path), text).expect("fixture file");
    }

    /// Runs the hook as the payload of a new lease, through the entry the gate calls, or under
    /// `limit` instead of the default time limit.
    pub(super) fn run(&self, interrupt: &Interrupt, limit: Option<Duration>) -> Ran {
        let loaded = &self.loaded;
        let mut lease = self.lease();
        let began = Instant::now();
        let result = match limit {
            None => payload::run(
                Outcome::new(),
                loaded,
                &mut lease,
                &Mode::Changed,
                Some("HEAD"),
                interrupt,
            ),
            Some(limit) => {
                let hook = Hook::declared(loaded, &Mode::Changed, Some("HEAD"))
                    .expect("hook")
                    .expect("declared");
                payload::within(Outcome::new(), &hook, &mut lease, interrupt, limit)
            }
        };
        let elapsed = began.elapsed();
        Ran {
            outcome: result.expect("the hook's run settles"),
            elapsed,
            run: lease.run().clone(),
        }
    }

    /// Whether the lease's run was ever launched.
    pub(super) fn launched(&self, run: &RunId) -> bool {
        let record = self.queue.store.launch_record(run).expect("launch record");
        record.is_some_and(|record| record.stage != fastgate_queue::store::Stage::Admitted)
    }

    pub(super) fn lease(&self) -> Lease {
        let request = Request {
            run: RunId::generate(),
            project: "fixture".into(),
            worktree: self.root(),
            target: "gate-check".into(),
            class: Class::Suite,
            priority: Priority::Normal,
            ask: Ask {
                threads_min: 1,
                threads_max: 1,
                memory: 256 << 20,
                temp: Some(TempLimits {
                    tmpdir: 1 << 20,
                    scratch: 1 << 20,
                }),
                slots: Default::default(),
                locks: Default::default(),
                alone: false,
            },
            cap: Cap::default(),
            expected_ms: None,
            checkout_cap: Cap::default(),
        };
        self.queue
            .admit(request, Wait::No, &mut |_| {})
            .expect("the hook's grant")
    }

    /// Waits for the PID the hook wrote to `name` in the project, and pins that process.
    pub(super) fn pin_written(&self, name: &str) -> OwnedFd {
        let path = self.root().join(name);
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let text = fs::read_to_string(&path).unwrap_or_default();
            if let Some(pid) = text.strip_suffix('\n').and_then(|pid| pid.parse().ok()) {
                return procs::pin(pid).expect("pin the hook's process");
            }
            assert!(Instant::now() < deadline, "the hook did not write {name}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Whether the pinned process has exited.
pub(super) fn gone(pin: &OwnedFd) -> bool {
    procs::exited_within(pin, Duration::ZERO).expect("process state")
}

fn queue(runtime: &Path) -> Queue {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(runtime.join("fastgate"))
        .expect("private queue runtime");
    let store = Store::at(&runtime.join("fastgate/queue")).expect("fixture queue");
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(0)),
        memory_floor: Amount::Count(1),
        disk_floor: Amount::Count(0),
        sweep_all_incremental: false,
        edit_lane: 0,
        starve_after: Duration::from_secs(600),
    };
    let mut queue = Queue::new(store, limits);
    queue.probe = Probe::Fixed(Machine::fixed(4, 8 << 30, 8 << 30));
    assert!(
        fastgate_queue::scope::available(),
        "the hook fixture needs a user systemd scope"
    );
    queue.scopes = true;
    queue.launcher = Some(launcher(runtime));
    queue
}

/// This test binary, run as fastgate's launcher over the private queue at `runtime`.
fn launcher(runtime: &Path) -> Vec<OsString> {
    let mut private = OsString::from(fastgate_queue::store::PRIVATE_QUEUE_ENV);
    private.push("=");
    private.push(runtime);
    let exe = std::env::current_exe().expect("test executable");
    [
        OsString::from("/usr/bin/env"),
        private,
        exe.into_os_string(),
    ]
    .into_iter()
    .chain(
        [
            "--exact",
            HELPER,
            "--quiet",
            "--test-threads=1",
            "--",
            DISPATCH,
        ]
        .map(OsString::from),
    )
    .collect()
}
