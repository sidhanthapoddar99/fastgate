//! The protected cache path with a real mount, tracer and retired queue producer.

mod fuse;

use fastgate_cache::{
    Cache, Context, Input, InputKind, Lookup, Prepared, ProtectedView, Provider, Unkeyable,
    ViewPin, ViewStamp,
};
use fastgate_home::{Home, Located, ProjectId, Source};
use fastgate_observe::{Evidence, Recorder, RunIdentity};
use fastgate_queue::{
    Ask, Cap, Class, Ended, Finished, Launch, Limits, Priority, Probe, Queue, Request, RunId,
    Store, Wait, machine::Machine, model::Amount,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant, SystemTime},
};

const UNIT: &str = "fixture";
const LANE: &str = "whole";
const GIB: u64 = 1 << 30;

struct Mount(PathBuf);
struct Pin(ProtectedView);

impl Provider for Mount {
    fn pin(&self, _: &RunIdentity) -> Result<Box<dyn ViewPin + '_>, Unkeyable> {
        let mut hash = Sha256::new();
        for path in ["command", "input", "hidden"] {
            let bytes = fs::read(self.0.join(path)).expect("sealed fixture content");
            hash.update(bytes.len().to_le_bytes());
            hash.update(bytes);
        }
        let stamp = ViewStamp {
            manifest: hash.finalize().into(),
            policy: [1; 32],
            logical_root: "fixture".into(),
        };
        Ok(Box::new(Pin(ProtectedView::entered(
            &self.0,
            stamp,
            [2; 32],
            "test-lane".into(),
            1,
        )?)))
    }
}

impl ViewPin for Pin {
    fn entered(&self) -> &ProtectedView {
        &self.0
    }

    fn recheck_grant(&self, _: Instant) -> Result<(), Unkeyable> {
        self.0.recheck()
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    home: Home,
    project: ProjectId,
    now: SystemTime,
    inputs: BTreeSet<Input>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("private queue and pass store");
        let home = Home::open(&Located {
            path: dir.path().join("home"),
            source: Source::Variable,
        })
        .expect("fixture home");
        let inputs = [
            ("command", InputKind::Executable),
            ("input", InputKind::Content),
        ]
        .map(|(path, kind)| Input {
            path: path.into(),
            kind,
        })
        .into();
        Self {
            dir,
            home,
            project: ProjectId::explicit(UNIT).expect("project"),
            now: SystemTime::now() + Duration::from_secs(3),
            inputs,
        }
    }

    fn cache(&self) -> Cache {
        Cache::open(&self.home, &self.project).expect("result store")
    }

    fn queue(&self) -> Queue {
        let limits = Limits {
            reserve_cpu: Amount::Count(0),
            reserve_memory: Some(Amount::Count(0)),
            memory_floor: Amount::Count(GIB),
            disk_floor: Amount::Count(0),
            sweep_all_incremental: false,
            edit_lane: 25,
            starve_after: Duration::from_secs(600),
        };
        let store = Store::at(&self.dir.path().join("queue")).expect("fixture queue");
        let mut queue = Queue::new(store, limits);
        queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
        queue.scopes = false;
        queue.launcher = Some(helper_argv(self.dir.path()));
        queue
    }
}

fn helper_argv(runtime: &Path) -> Vec<OsString> {
    let mut private_probe = OsString::from(fastgate_queue::store::PRIVATE_QUEUE_ENV);
    private_probe.push("=");
    private_probe.push(runtime.as_os_str());
    [
        "/usr/bin/env".into(),
        private_probe,
        std::env::current_exe()
            .expect("test executable")
            .into_os_string(),
    ]
    .into_iter()
    .chain(
        [
            "--exact",
            "runview::cache::protected_tests::queue_helper",
            "--quiet",
            "--test-threads=1",
            "--",
            "protected-cache-launch",
        ]
        .map(OsString::from),
    )
    .collect()
}

#[test]
fn queue_helper() {
    let argv: Vec<_> = std::env::args_os().collect();
    if let Some(pos) = argv.iter().position(|arg| arg == "protected-cache-launch") {
        std::process::exit(fastgate_queue::launch::launcher(&argv[pos + 1..]));
    }
}

fn identity(run: &str) -> RunIdentity {
    RunIdentity {
        run_id: run.into(),
        target: UNIT.into(),
        lane: LANE.into(),
    }
}

fn context(arg: &str) -> Context<'_> {
    static IDENTITIES: BTreeMap<String, [u8; 32]> = BTreeMap::new();
    static ENV: BTreeMap<OsString, OsString> = BTreeMap::new();
    Context {
        unit: UNIT,
        lane: LANE,
        config: arg.as_bytes(),
        fastgate_binary: [3; 32],
        toolchain: &IDENTITIES,
        derived: &IDENTITIES,
        environment: &ENV,
    }
}

fn request(run: &RunIdentity, worktree: &Path) -> Request {
    Request {
        run: RunId::new(&run.run_id).expect("run ID"),
        project: UNIT.into(),
        target: UNIT.into(),
        worktree: worktree.to_owned(),
        class: Class::Suite,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: GIB,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        expected_ms: None,
        checkout_cap: Cap::default(),
    }
}

fn trace(
    f: &Fixture,
    mount: &Mount,
    ready: &Prepared<'_>,
    run: &RunIdentity,
    arg: &str,
) -> (Evidence, Finished) {
    let mut recorder = Recorder::new(ready.view().observation_policy(), run.clone());
    let trace = recorder
        .begin(None)
        .expect("tracer probe")
        .expect("host strace");
    let args: Vec<_> = trace
        .prefix()
        .into_iter()
        .chain(["./command".into(), arg.into()])
        .map(OsString::from)
        .collect();
    let mut lease = f
        .queue()
        .admit(request(run, &mount.0), Wait::yes(), &mut |_| {})
        .expect("reserve fixture producer");
    let Launch::Started(started) = lease
        .launch(&args, |cmd| {
            cmd.current_dir(&mount.0)
                .stdin(Stdio::null())
                .stdout(Stdio::null());
        })
        .expect("start tracer through queue")
    else {
        panic!("fixture was cancelled")
    };
    let finished = started.wait().expect("retire the complete tree");
    let exit = match finished.ended {
        Ended::Exited(status) => status.code(),
        ref ended => panic!("trace never exited: {ended:?}"),
    };
    recorder.ended(trace, exit, finished.left != 0);
    (recorder.finish(), finished)
}

#[test]
#[ignore = "requires the prepared real read-only bind fixture"]
fn a_protected_command_passes_only_on_matching_live_evidence() {
    let mounts =
        PathBuf::from(std::env::var_os("FASTGATE_TEST_CACHE_VIEWS").expect("fixture mounts"));
    let f = Fixture::new();
    let keys = f.home.case_keys().expect("pass keys");
    let stable = Mount(mounts.join("stable"));
    let run = identity("first");
    let config = context("input");
    let ready = Prepared::start(&stable, &run, &config, &f.inputs, &keys, f.now).expect("view");
    let (record, finished) = trace(&f, &stable, &ready, &run, "input");
    assert!(matches!(finished.ended, Ended::Exited(exit) if exit.success()));
    assert!(record.producers_passed(), "{record:?}");
    assert!(record.unkeyable().is_empty(), "{record:?}");
    let later = identity("later");
    let lookup = Prepared::start(&stable, &later, &config, &f.inputs, &keys, f.now).unwrap();
    assert!(matches!(
        lookup.lookup(&f.cache(), f.now, true).unwrap(),
        Lookup::Miss(_)
    ));
}
