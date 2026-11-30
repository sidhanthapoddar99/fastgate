use super::*;
use crate::machine::Machine;
use crate::store::{Presence, liveness};
use crate::{Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, Wait};

pub(crate) fn planned(root: &Path) -> (Store, Lease, Slice) {
    assert!(scope::available(), "the monitor proof needs a user manager");
    use std::os::unix::fs::DirBuilderExt;
    let private = root.join("fastgate");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .expect("private runtime");
    let store = Store::at(&private.join("queue")).expect("store");
    let limits = Limits::from_config(&Default::default()).expect("limits");
    let mut queue = Queue::new(store.clone(), limits);
    queue.scopes = false;
    queue.probe = Probe::Fixed(Machine::fixed(16, 128 << 30, 128 << 30));
    let label = root
        .file_name()
        .and_then(|name| name.to_str())
        .expect("fixture root");
    let run = RunId::new(&format!(
        "pending-monitor-{}",
        label.trim_start_matches('.')
    ))
    .expect("id");
    let mut lease = queue
        .admit(
            Request {
                run: run.clone(),
                project: "fixture".into(),
                worktree: root.to_owned(),
                target: "fixture".into(),
                class: Class::Edit,
                priority: Priority::Normal,
                ask: Ask {
                    threads_min: 1,
                    threads_max: 1,
                    memory: 256 << 20,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
                cap: Cap::default(),
                checkout_cap: Cap::default(),
            },
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let slice = Slice::for_run(&run);
    lease.slice = Some(slice.clone());
    (store, lease, slice)
}

struct Monitor<'a> {
    slice: &'a Slice,
    owner: SliceOwnership,
}

impl<'a> Monitor<'a> {
    fn accepted(slice: &'a Slice, ack: &str, cap: u64, weight: u32) -> Self {
        let owner = slice
            .create(ack, cap, weight)
            .expect("systemd accepted the unit");
        let monitor = Self { slice, owner };
        let end = Instant::now() + Duration::from_secs(5);
        while slice.bind_ownership(&monitor.owner).is_err() {
            assert!(
                Instant::now() < end,
                "the accepted monitor did not activate"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        monitor
    }
}

impl Drop for Monitor<'_> {
    fn drop(&mut self) {
        self.slice.stop_owned(&self.owner, false);
    }
}

fn check_claim(store: &Store, id: &RunId, slice: &Slice, ack: &str) -> PathBuf {
    let record = store.launch_record(id).expect("read").expect("record");
    assert_eq!(record.stage, Stage::Launching);
    assert!(record.slice.is_none() && record.slice_dir.is_none());
    assert!(
        record.slice_ownership.unverified(),
        "a format-1 reader can read this launch"
    );
    assert_eq!(record.ack.as_deref(), Some(ack));
    let path = store.dir("cleanup").join(format!("{ack}.monitor"));
    let bytes = std::fs::read(&path).expect("the claim precedes the manager request");
    let claim: serde_json::Value = serde_json::from_slice(&bytes).expect("claim");
    assert_eq!(claim["pending"]["slice"], slice.name);
    assert_eq!(claim["pending"]["dir"], slice.dir().to_str().expect("path"));
    assert_eq!(
        claim["pending"]["ownership"],
        serde_json::to_value(SliceOwnership::claim(ack)).expect("owner")
    );
    path
}

fn reclaim(store: &Store, lease: Lease, pending: &Path) {
    let run = lease.run().clone();
    let path = store.lease_path(&run);
    lease.release().expect("retire starter");
    assert_ne!(liveness(&path), crate::store::Liveness::Alive);
    let lock = store.admission().expect("admission");
    let record = store.launch_record(&run).expect("read").expect("record");
    assert_eq!(record.presence(), Presence::Absent);
    let scan = store.scan().expect("scan");
    assert!(
        scan.dead.contains(&path),
        "the pending claim holds no grant"
    );
    store.reclaim(&lock, &scan.dead).expect("retire the lease");
    lock.release().expect("release admission");
    assert!(pending.is_file(), "reclaim must keep the cleanup claim");
}

fn removed(store: &Store, slice: &Slice, pending: &Path) {
    let end = Instant::now() + Duration::from_secs(5);
    while pending.exists() {
        assert!(Instant::now() < end, "cleanup never settled {}", slice.name);
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!slice.dir().exists(), "the owned monitor was removed");
}

#[test]
fn a_lost_create_reply_leaves_a_recoverable_monitor_claim() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let mut monitor = None;
    let mut pending = None;
    let result = lease.launch_with_creator(
        &["true".into()],
        StartWait::No,
        None,
        |_| panic!("the launcher must not spawn after a lost reply"),
        |planned, ack, cap, weight| {
            pending = Some(check_claim(&store, &id, planned, ack));
            monitor = Some(Monitor::accepted(&slice, ack, cap, weight));
            Err("the manager's reply was lost".into())
        },
    );
    let fault = result.expect_err("the unconfirmed create cannot start work");
    assert!(fault.cause.contains("reply was lost"));
    let pending = pending.expect("claim");
    reclaim(&store, lease, &pending);
    removed(&store, &slice, &pending);
    drop(monitor);
}

#[test]
fn a_launcher_that_uses_its_start_budget_defers_monitor_stop() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let timeout = Duration::from_secs(2);
    let mut pending = None;
    let fault = lease
        .launch_with_creator(
            &["true".into()],
            StartWait::For(timeout),
            None,
            |_| std::thread::sleep(timeout),
            |planned, ack, cap, weight| {
                pending = Some(check_claim(&store, &id, planned, ack));
                planned.create(ack, cap, weight)
            },
        )
        .expect_err("expired launch cannot spawn");
    assert!(fault.cause.contains("deadline"), "{fault:?}");
    let pending = pending.expect("durable monitor claim");
    assert!(
        slice.dir().is_dir(),
        "foreground cleanup used no new budget"
    );
    assert!(pending.is_file(), "the unbound monitor can be swept");
    store.cleanup();
    assert!(pending.is_file(), "the starter still owns its lock");
    lease.release().expect("release starter's lock");
    assert_eq!(
        store.lease_liveness(&store.lease_path(&id)),
        crate::store::Liveness::Dead
    );
    removed(&store, &slice, &pending);
}

#[test]
fn a_stalled_pin_leaves_queue_liveness_and_settlement_unproved() {
    let root = tempfile::tempdir().expect("private store");
    let (store, lease, slice) = planned(root.path());
    let registration = lease.record().ticket.registration();
    let monitor = Monitor::accepted(&slice, "stalled-pin", 256 << 20, 100);
    let mut record = crate::store::LaunchRecord::admitted();
    record.stage = Stage::Running;
    record.registered = Some(registration.seq);
    record.slice_dir = Some(slice.dir());
    record.slice_ownership = slice.bind_ownership(&monitor.owner).expect("bound slice");
    let lock = store.admission().expect("admission");
    store
        .write_launch(&lock, lease.run(), &record)
        .expect("fixture record");
    lock.release().expect("release admission");
    lease.release().expect("release starter");

    let live = with_blocked_pin(|_| store.lease_liveness(&store.lease_path(&registration.run)));
    assert!(
        matches!(live, crate::store::Liveness::Unknown(why) if why.contains("deadline elapsed"))
    );

    let mut child = Command::new("/bin/true").spawn().expect("fixture launcher");
    child.wait().expect("launcher exited");
    let started = Started {
        child,
        store,
        registration,
        owns: true,
        slice: Some(slice.clone()),
        ack: root.path().join("fixture.ack"),
        began: Instant::now(),
        start_window: StartWindow::No,
        warnings: Vec::new(),
    };
    let settled = with_blocked_pin(|end| started.settle(Some(end)));
    let fault = settled.expect_err("no retirement proof after a pin timeout");
    assert!(fault.cause.contains("deadline elapsed"), "{fault:?}");
}

fn with_blocked_pin<T>(work: impl FnOnce(Instant) -> T) -> T {
    crate::scope::with_stalled_pin(|| {
        let began = Instant::now();
        let end = began + Duration::from_millis(350);
        let result = crate::bounded_io::within(Some(end), || work(end));
        assert!(began.elapsed() < Duration::from_secs(2));
        result
    })
}

#[test]
fn a_dead_starters_claim_waits_for_delayed_manager_creation() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let mut submitted = None;
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = lease.launch_with_creator(
            &["true".into()],
            StartWait::No,
            None,
            |_| panic!("the launcher must not be spawned"),
            |planned, ack, cap, weight| {
                let pending = check_claim(&store, &id, planned, ack);
                submitted = Some((ack.to_owned(), cap, weight, pending));
                panic!("starter lost after sending before the reply");
            },
        );
    }));
    assert!(died.is_err());
    let (ack, cap, weight, pending) = submitted.expect("a claim preceded submission");
    reclaim(&store, lease, &pending);
    store.cleanup();
    assert!(pending.is_file(), "a late create is still possible");
    let _monitor = Monitor::accepted(&slice, &ack, cap, weight);
    removed(&store, &slice, &pending);
}

#[test]
#[ignore = "requires the pinned fast-gate 0.1.13 binary in FG_TEST_OLD_QUEUE_BIN"]
fn the_old_planner_admits_across_an_uncertain_monitor_creation() {
    let old = std::env::var_os("FG_TEST_OLD_QUEUE_BIN").expect("pinned reader binary");
    let root = tempfile::tempdir().expect("private store");
    assert!(
        Command::new("git")
            .args(["init", "-q"])
            .current_dir(root.path())
            .status()
            .expect("git init")
            .success()
    );
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let mut accepted = None;
    let fault = lease
        .launch_with_creator(
            &["true".into()],
            StartWait::No,
            None,
            |_| panic!("the unconfirmed launcher cannot start"),
            |planned, ack, cap, weight| {
                let pending = check_claim(&store, &id, planned, ack);
                assert_old_admits(&old, root.path(), "old-while-live");
                accepted = Some((Monitor::accepted(&slice, ack, cap, weight), pending));
                Err("lost reply".into())
            },
        )
        .expect_err("submission was not acknowledged");
    assert!(fault.cause.contains("lost reply"));
    lease.release().expect("starter gone");
    assert_old_admits(&old, root.path(), "old-after-death");
    let (_monitor, pending) = accepted.expect("monitor");
    assert!(
        pending.is_file(),
        "the old reader must preserve the sidecar"
    );
    removed(&store, &slice, &pending);
}

fn assert_old_admits(old: &std::ffi::OsStr, root: &Path, run: &str) {
    let output = Command::new(old)
        .env("FASTGATE_PRIVATE_QUEUE", root)
        .env("FASTGATE_HOME", root.join("home"))
        .env_remove(crate::LEASE_ENV)
        .current_dir(root)
        .args([
            "queue",
            "exec",
            "--run",
            run,
            "--no-wait",
            "--edit",
            "--threads",
            "1",
            "--memory",
            "256MiB",
            "--",
            "true",
        ])
        .output()
        .expect("run old reader");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn stalled_lane_counter_refuses_startup() {
    use crate::scope::with_stalled_counter;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("fastgate_lane.slice");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("cgroup.events"), "populated 1\n").unwrap();
    let slice = Slice::from_dir(&dir).expect("lane scope");
    let stat = rustix::fs::stat(&dir).unwrap();
    let owned = SliceOwnership::Owned {
        device: stat.st_dev,
        inode: stat.st_ino,
        invocation: "fixture".into(),
    };
    let (result, elapsed) = with_stalled_counter(|| {
        let started = Instant::now();
        let result = bind_lane_scope(
            Some(&slice),
            &owned,
            MonotonicDeadline::after(Duration::from_millis(200)).unwrap(),
            &mut |_, _, _| panic!("a stalled lane must not reach the authorization journal"),
        );
        (result, started.elapsed())
    });
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("read deadline elapsed")
    );
    assert!(elapsed < Duration::from_secs(2));
}
