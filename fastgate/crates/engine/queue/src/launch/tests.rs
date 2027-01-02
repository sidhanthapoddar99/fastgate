mod cancel_job;
pub(crate) mod inherited_start;
mod observed_wait;
pub(crate) mod startup_ack;

use super::*;
use fastgate_base::test_wait::until;

/// Runs `work` with the next cgroup pin on this thread blocked in the shared reader pool, which
/// the queue's other stalls also use, so only one of them holds a worker at a time.
fn with_stalled_pin<T>(work: impl FnOnce() -> T) -> T {
    let _serial = crate::stalls::serial();
    crate::machine::units::systemd::lease::testing::with_stalled_pin(work)
}
use crate::store::{Liveness, liveness};
use crate::{Probe, Queue};
use fastgate_schedule::model::Machine;
use fastgate_schedule::{Limits, Request, Wait};

impl Lease {
    /// Launches through a slice request the test makes itself.
    fn launch_with_creator(
        &mut self,
        argv: &[OsString],
        wait: StartWait,
        setup: impl FnOnce(&mut Command),
        create: impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, RunError>,
    ) -> fastgate_diag::Result<Launch> {
        self.launch_configured(argv, wait, setup, create, LaunchBinding::default())
    }
}

pub(crate) fn planned(root: &Path) -> (Store, Lease, Slice) {
    assert!(scope::available(), "the monitor proof needs a user manager");
    use std::os::unix::fs::DirBuilderExt;
    let private = root.join("fastgate");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .expect("private runtime");
    let store = Store::at(&private.join("queue")).expect("store");
    let queue = fixture_queue(&store);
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
        .admit(fixture_request(root, run.clone(), 1), Wait::No, &mut |_| {})
        .expect("lease");
    let slice = Slice::for_run(&run);
    lease.slice = Some(slice.clone());
    (store, lease, slice)
}

pub(crate) fn fixture_queue(store: &Store) -> Queue {
    use fastgate_base::amount::Amount;

    let mut limits = Limits::test_defaults();
    limits.reserve_cpu = Amount::Count(0);
    limits.disk_floor = Amount::Count(0).into();
    let mut queue = Queue::new(store.clone(), limits);
    queue.scopes = false;
    queue.probe = Probe::Fixed(Machine::fixed(2, 128 << 30, 128 << 30));
    queue
}

pub(crate) fn fixture_request(root: &Path, run: RunId, threads: u32) -> Request {
    crate::ticket::fixture(run, root, "fixture", "fixture", threads, 256 << 20)
}

fn full_width(store: &Store, root: &Path) -> fastgate_diag::Result<Lease> {
    let run = RunId::new("full-width").expect("id");
    fixture_queue(store).admit(fixture_request(root, run, 2), Wait::No, &mut |_| {})
}

pub(super) struct Monitor<'a> {
    slice: &'a Slice,
    pub(super) owner: SliceOwnership,
}

impl<'a> Monitor<'a> {
    pub(super) fn accepted(slice: &'a Slice, ack: &str, cap: u64, weight: u32) -> Self {
        let owner = slice
            .create(ack, cap, weight)
            .expect("systemd accepted the unit");
        let monitor = Self { slice, owner };
        until("the accepted monitor to be active", || {
            slice.bind_ownership(&monitor.owner).is_ok()
        });
        monitor
    }
}

impl Drop for Monitor<'_> {
    fn drop(&mut self) {
        let _ = self.slice.stop_owned(&self.owner, false);
    }
}

fn check_submission(store: &Store, id: &RunId, slice: &Slice, ack: &str) -> PathBuf {
    check_monitor(store, id, slice, ack, SliceOwnership::submitting(ack))
}

fn check_monitor(
    store: &Store,
    id: &RunId,
    slice: &Slice,
    ack: &str,
    expected: SliceOwnership,
) -> PathBuf {
    let record = store.launch_record(id).expect("read").expect("record");
    assert_eq!(record.stage, Stage::Launching);
    assert!(record.slice.is_none() && record.slice_dir.is_none());
    assert!(
        record.slice_ownership.unverified(),
        "a format-1 reader can read this launch"
    );
    assert_eq!(record.ack.as_deref(), Some(ack));
    let path = store.dir("cleanup").join(format!("{ack}.monitor"));
    let bytes = std::fs::read(&path).expect("the marker precedes the manager request");
    let claim: serde_json::Value = serde_json::from_slice(&bytes).expect("claim");
    assert_eq!(claim["pending"]["slice"], slice.name);
    assert_eq!(claim["pending"]["dir"], slice.dir().to_str().expect("path"));
    assert_eq!(
        claim["pending"]["ownership"],
        serde_json::to_value(expected).expect("owner")
    );
    path
}

fn assert_pending_charge(store: &Store, lease: Lease, pending: &Path) {
    let run = lease.run().clone();
    let path = store.lease_path(&run);
    lease.release().expect("release the starter");
    assert_ne!(liveness(&path), Liveness::Alive);
    assert_eq!(store.lease_liveness(&path), Liveness::Retiring);
    let scan = store.scan().expect("scan");
    assert!(!scan.dead.contains(&path));
    assert_eq!(
        scan.leases
            .iter()
            .find(|live| live.lease.run() == &run)
            .expect("live grant")
            .lease
            .grant
            .threads,
        1
    );
    assert!(pending.is_file(), "keep the exact cleanup claim");
}

fn removed(store: &Store, slice: &Slice, pending: &Path) {
    until("cleanup to settle the unit", || {
        store.cleanup();
        !pending.exists()
    });
    assert!(!slice.dir().exists(), "the owned monitor was removed");
}

fn assert_released_without_create(store: &Store, lease: Lease, pending: &Path, root: &Path) {
    let path = store.lease_path(lease.run());
    lease.release().expect("release the starter");
    assert_eq!(store.lease_liveness(&path), Liveness::Dead);
    assert_eq!(
        full_width(store, root)
            .expect("no create holds the grant")
            .threads(),
        2
    );
    until("cleanup to take the never-submitted claim", || {
        store.cleanup();
        !pending.exists()
    });
}

/// A start that is killed leaves the last record it wrote. Each one that names the slice also says
/// what proves who made it, so no reader has to guess whose slice it is.
#[test]
fn a_start_killed_at_any_step_leaves_no_slice_without_its_proof() {
    let root = tempfile::tempdir().expect("private store");
    let (store, lease, slice) = planned(root.path());
    let registration = lease.record().ticket.registration();
    let ack_path = reserve_ack(&store, &registration).expect("reserve the receipt");
    let ack = ack_name(&ack_path);
    let names_its_slice = |step: &str| {
        let record = store.launch_record(lease.run()).expect("read");
        let record = record.expect("a record");
        let named = record.slice_dir.is_some();
        assert!(!named || !record.slice_ownership.unverified(), "{step}");
        named
    };
    assert!(!names_its_slice("granted"));
    lease
        .mark_launching(Some(&slice), &registration, ack, None)
        .expect("claim before submit");
    assert!(!names_its_slice("claimed"));
    let mut monitor = None;
    let owner = lease
        .submit_slice(&slice, &registration, ack, None, || {
            assert!(!names_its_slice("before the request"));
            let made = Monitor::accepted(&slice, ack, 256 << 20, 100);
            assert!(!names_its_slice("before the answer"));
            let owner = made.owner.clone();
            monitor = Some(made);
            Ok(owner)
        })
        .expect("systemd took the request")
        .expect("nobody cancelled it");
    lease
        .confirm_slice(&slice, &registration, ack, &owner, None)
        .expect("record the slice");
    assert!(names_its_slice("confirmed"));
    drop(monitor);
}

#[test]
fn the_deadline_after_claim_frees_the_grant_without_submitting() {
    let root = tempfile::tempdir().expect("private store");
    let (store, lease, slice) = planned(root.path());
    let registration = lease.record().ticket.registration();
    let ack_path = reserve_ack(&store, &registration).expect("reserve the receipt");
    let ack = ack_name(&ack_path);
    assert!(
        lease
            .mark_launching(Some(&slice), &registration, ack, None)
            .expect("claim before submit")
    );
    let pending = check_monitor(&store, lease.run(), &slice, ack, SliceOwnership::claim(ack));

    let fault = lease
        .submit_slice(&slice, &registration, ack, Some(Instant::now()), || {
            panic!("the expired starter must not call the manager");
        })
        .expect_err("startup expired");
    assert!(fault.cause.contains("deadline"), "{fault:?}");
    check_monitor(&store, lease.run(), &slice, ack, SliceOwnership::claim(ack));
    assert_released_without_create(&store, lease, &pending, root.path());
    assert!(!slice.dir().exists());
}

#[test]
fn a_request_that_never_left_frees_the_grant() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let mut submitted = None;
    let fault = lease
        .launch_with_creator(
            &["true".into()],
            StartWait::No,
            |_| panic!("no launcher starts without its slice"),
            |slice, ack, cap, weight| {
                let pending = check_submission(&store, &id, slice, ack);
                submitted = Some((ack.to_owned(), pending));
                // No time is left to reach the manager.
                fastgate_base::bounded_io::within(Some(Instant::now()), || {
                    slice.create(ack, cap, weight)
                })
            },
        )
        .expect_err("the manager was never asked");
    assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
    let (ack, pending) = submitted.expect("submission was marked before the request");
    check_monitor(&store, &id, &slice, &ack, SliceOwnership::claim(&ack));
    assert_released_without_create(&store, lease, &pending, root.path());
    assert!(!slice.dir().exists());
}

/// Launches with a `create` that fails, and returns the launch's receipt.
fn failed_create(
    store: &Store,
    lease: &mut Lease,
    create: impl FnOnce(&Slice, &str, u64, u32) -> Result<SliceOwnership, RunError>,
) -> String {
    let run = lease.run().clone();
    let mut submitted = None;
    let fault = lease
        .launch_with_creator(
            &["true".into()],
            StartWait::No,
            |_| panic!("a refused create cannot spawn its launcher"),
            |slice, ack, cap, weight| {
                check_submission(store, &run, slice, ack);
                submitted = Some(ack.to_owned());
                create(slice, ack, cap, weight)
            },
        )
        .expect_err("the manager rejected the call");
    assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
    submitted.expect("the submission was recorded")
}

#[test]
fn a_definite_create_refusal_releases_the_grant_without_a_slice() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let ack = failed_create(&store, &mut lease, |_, _, _, _| {
        Err(RunError::Refused(std::io::Error::other("masked")))
    });
    let pending = check_monitor(
        &store,
        lease.run(),
        &slice,
        &ack,
        SliceOwnership::claim(&ack),
    );
    assert_released_without_create(&store, lease, &pending, root.path());
    assert!(!slice.dir().exists());
}

#[test]
fn a_foreign_unit_of_the_name_proves_an_unknown_create_refused_and_is_never_stopped() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let foreign = Monitor::accepted(&slice, "foreign-owner", 256 << 20, 100);
    let ack = failed_create(&store, &mut lease, Slice::create);
    let pending = check_submission(&store, lease.run(), &slice, &ack);
    assert_pending_charge(&store, lease, &pending);
    store.cleanup();
    assert!(!pending.exists(), "one unit per name, so the launch is out");
    assert!(
        slice.bind_ownership(&foreign.owner).is_ok(),
        "cleanup must never stop a foreign unit"
    );
    full_width(&store, root.path()).expect("the grant was freed");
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
        |_| panic!("the launcher must not spawn after a lost reply"),
        |planned, ack, cap, weight| {
            pending = Some(check_submission(&store, &id, planned, ack));
            monitor = Some(Monitor::accepted(&slice, ack, cap, weight));
            Err(RunError::Unconfirmed(std::io::Error::other(
                "the manager's reply was lost",
            )))
        },
    );
    let fault = result.expect_err("the unconfirmed create cannot start work");
    assert!(fault.cause.contains("reply was lost"));
    let pending = pending.expect("claim");
    assert_pending_charge(&store, lease, &pending);
    removed(&store, &slice, &pending);
    assert_eq!(
        full_width(&store, root.path())
            .expect("the grant was freed")
            .threads(),
        2
    );
    drop(monitor);
}

/// Keep a real systemd start job ahead of the slice's job until this fixture opens its gate.
struct HeldStart {
    release: PathBuf,
    unit: String,
}

impl HeldStart {
    fn new(root: &Path, slice: &Slice) -> Self {
        let release = root.join("manager-release");
        let ready = root.join("manager-ready");
        let unit = format!("{}-fixture.service", slice.name.trim_end_matches(".slice"));
        let result = Command::new("systemd-run")
            .args([
                "--user",
                "--quiet",
                "--collect",
                "--no-block",
                "--unit",
                &unit,
            ])
            .args(["--property=Type=oneshot", "--property=TimeoutStartSec=30s"])
            .args([
                "--",
                "/bin/sh",
                "-c",
                r#"touch "$1"; until test -e "$2"; do /bin/sleep .02; done"#,
                "fixture",
            ])
            .arg(&ready)
            .arg(&release)
            .status()
            .expect("start the dependency");
        assert!(result.success());
        let held = Self { release, unit };
        until("the dependency to start", || ready.exists());
        held
    }

    fn submit(&self, slice: &Slice, ack: &str) -> SliceOwnership {
        let claim = fastgate_exec::isolation::systemd::lease::description(ack);
        let output = Command::new("busctl")
            .args([
                "--user",
                "call",
                "org.freedesktop.systemd1",
                "/org/freedesktop/systemd1",
                "org.freedesktop.systemd1.Manager",
                "StartTransientUnit",
                "ssa(sv)a(sa(sv))",
                &slice.name,
                "fail",
                "2",
                "Description",
                "s",
                &claim,
                "After",
                "as",
                "1",
                &self.unit,
                "0",
            ])
            .output()
            .expect("submit the slice");
        assert!(output.status.success(), "{output:?}");
        assert!(
            !slice.dir().exists(),
            "the job is queued before cgroup creation"
        );
        SliceOwnership::Created { claim }
    }

    fn release(&self) {
        std::fs::write(&self.release, b"").expect("release the dependency");
    }
}

impl Drop for HeldStart {
    fn drop(&mut self) {
        let _ = std::fs::write(&self.release, b"");
    }
}

/// A backend without a soft line starts a gate when it holds a hard budget with kill evidence,
/// and never passes a soft line to the launcher; backends without one keep their refusal.
#[test]
fn a_backend_without_a_soft_line_starts_a_gate_under_a_hard_budget() {
    use fastgate_exec::capabilities::{Declared, Enforcement, Kind, Probed, Readings};
    let root = tempfile::tempdir().expect("private store");
    let store = Store::at(&root.path().join("queue")).expect("store");
    let interrupt = Interrupt::manual();
    let darwin_ok = Declared::darwin(Ok(16 << 20));
    let group = Declared::linux(Readings {
        manager: Ok(false),
        io: Ok(true),
        cpu: Ok(true),
        swap: Ok(true),
        write_sampling: true,
    });
    let kernel = Probed::Known(Enforcement::Kernel);
    for denied in [
        group,
        Declared::darwin(Err("denied".into())),
        Declared::darwin(Ok(0)),
        Declared::job(kernel.clone(), kernel),
    ] {
        assert_eq!(
            gate_memory_high(true, false, &denied).err(),
            Some(denied.backend.gate_refusal()),
            "{denied:?}"
        );
    }
    assert_eq!(
        gate_memory_high(false, false, &darwin_ok).err(),
        Some(Kind::Darwin.gate_refusal())
    );
    assert!(matches!(
        gate_memory_high(true, false, &darwin_ok),
        Ok(MemoryHigh::Unlimited)
    ));
    let mut lease = full_width(&store, root.path()).expect("lease without slice");
    lease.launcher = Some(observed_wait::helper());
    let marker = root.path().join("gate-ran");
    let argv = ["touch".into(), marker.clone().into_os_string()];
    let finished = lease
        .run_to_end_with(
            &argv,
            StartWait::For(Duration::from_secs(10)),
            (Role::Gate, &interrupt),
            || darwin_ok.clone(),
            |cmd| {
                cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path());
            },
            (|_| |_: &Path| {}, |_, wait| wait()),
        )
        .expect("hard-budget backend runs gate")
        .expect("not cancelled");
    assert!(matches!(finished.ended, Ended::Exited(s) if s.success()));
    assert!(marker.exists());
}

/// A refusal or a cancel before the start runs nothing, and each says which of them it was.
#[test]
fn a_launch_that_may_not_start_is_refused_or_cancelled_before_its_payload() {
    let root = tempfile::tempdir().expect("private store");
    let store = Store::at(&root.path().join("queue")).expect("store");
    let mut lease = full_width(&store, root.path()).expect("a lease with no scope");
    let interrupt = Interrupt::manual();
    let marker = root.path().join("unexpected-payload");
    let argv = ["touch".into(), marker.clone().into_os_string()];
    let launch = |lease: &mut Lease, role| {
        lease.run_to_end(
            &argv,
            StartWait::No,
            (role, &interrupt),
            |_| {},
            |_| -> fn(&Path) { panic!("nothing may start") },
        )
    };
    let gate = launch(&mut lease, Role::Gate);
    let own = fastgate_exec::isolation::Backend::host().map(|host| host.kind());
    let own = own.unwrap_or(fastgate_exec::capabilities::Kind::platform());
    assert_eq!(gate.expect_err("no scope").cause, own.gate_refusal());
    let held = lease.file.take();
    let fault = launch(&mut lease, Role::WriteCapped(1)).expect_err("an enclosing run's lease");
    assert_eq!(fault.cause, "a write cap requires a new run lease");
    lease.file = held;
    interrupt
        .asked
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let cancelled = launch(&mut lease, Role::Command);
    assert!(matches!(cancelled, Ok(None)), "{cancelled:?}");
    assert!(!marker.exists());
}

#[test]
fn an_interrupted_accepted_job_holds_its_grant_until_the_exact_slice_retires() {
    check_held_create(true);
}

#[test]
fn a_lost_reply_to_a_held_start_job_holds_its_grant_until_the_exact_slice_retires() {
    check_held_create(false);
}

fn check_held_create(replied: bool) {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let held = HeldStart::new(root.path(), &slice);
    let interrupt = Interrupt::manual();
    let marker = root.path().join("unexpected-payload");
    let mut pending = None;
    let fault = lease
        .launch_configured(
            &["touch".into(), marker.clone().into_os_string()],
            StartWait::For(Duration::from_secs(4)),
            |_| {
                interrupt
                    .asked
                    .store(true, std::sync::atomic::Ordering::Relaxed)
            },
            |planned, ack, _, _| {
                pending = Some(check_submission(&store, &id, planned, ack));
                let owner = held.submit(planned, ack);
                if replied {
                    Ok(owner)
                } else {
                    Err(RunError::Unconfirmed(std::io::Error::other(
                        "systemd's reply was lost",
                    )))
                }
            },
            LaunchBinding {
                interrupt: Some(&interrupt),
                ..LaunchBinding::default()
            },
        )
        .expect_err("the binding deadline cannot prove the queued slice retired");
    assert_eq!(interrupt.requested(), replied);
    if replied {
        assert!(
            format!("{fault:?}").contains("retirement was not proved"),
            "{fault:?}"
        );
    } else {
        assert!(fault.cause.contains("reply was lost"), "{fault:?}");
    }
    let pending = pending.expect("claim");
    assert_pending_charge(&store, lease, &pending);
    let fault = full_width(&store, root.path()).expect_err("the accepted job keeps its grant");
    assert_eq!(fault.code.id, code::WOULD_WAIT.id, "{fault:?}");
    store.cleanup();
    assert!(
        pending.is_file(),
        "no manager retirement proof before the job can run"
    );
    let fault = fixture_queue(&store)
        .cancel(&id)
        .expect_err("a cancel frees no queued launch");
    assert_eq!(fault.code.id, code::SIGNAL_FAILED.id, "{fault:?}");
    assert!(replied || fault.cause.contains("queued"), "{fault:?}");
    assert!(pending.is_file() && !slice.dir().exists());
    assert!(!marker.exists());

    held.release();
    removed(&store, &slice, &pending);
    assert_eq!(
        full_width(&store, root.path())
            .expect("the grant was freed")
            .threads(),
        2
    );
    assert!(!marker.exists());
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
            |_| std::thread::sleep(timeout),
            |planned, ack, cap, weight| {
                pending = Some(check_submission(&store, &id, planned, ack));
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
        Liveness::Retiring
    );
    removed(&store, &slice, &pending);
    assert_eq!(store.lease_liveness(&store.lease_path(&id)), Liveness::Dead);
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
        startup: StartTimers::begin(StartWindow::No),
        foreground: None,
        owner_hold: None,
        progress: None,
        launcher_scope: None,
        disks: Default::default(),
    };
    let settled = with_blocked_pin(|end| started.settle(Some(end), None, None, None, &|| false));
    let fault = settled.expect_err("no retirement proof after a pin timeout");
    assert!(fault.cause.contains("deadline elapsed"), "{fault:?}");
}

fn with_blocked_pin<T>(work: impl FnOnce(Instant) -> T) -> T {
    with_stalled_pin(|| {
        let began = Instant::now();
        let end = began + Duration::from_millis(350);
        let result = fastgate_base::bounded_io::within(Some(end), || work(end));
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "the stalled pin ended it"
        );
        result
    })
}

#[test]
fn a_dead_starters_unsubmitted_claim_settles_once_systemd_has_no_such_unit() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let mut submitted = None;
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = lease.launch_with_creator(
            &["true".into()],
            StartWait::No,
            |_| panic!("the launcher must not be spawned"),
            |planned, ack, _, _| {
                submitted = Some(check_submission(&store, &id, planned, ack));
                panic!("starter killed between claim and request");
            },
        );
    }));
    assert!(died.is_err());
    let pending = submitted.expect("a claim preceded submission");
    assert_pending_charge(&store, lease, &pending);
    let fault = full_width(&store, root.path()).expect_err("the pending grant must still count");
    assert_eq!(fault.code.id, code::WOULD_WAIT.id, "{fault:?}");
    removed(&store, &slice, &pending);
    assert_eq!(
        full_width(&store, root.path())
            .expect("the grant was freed")
            .threads(),
        2
    );
}

/// One press can arrive twice, and a script runner's copy of it counts for no second one.
#[test]
fn ctrl_c_counts_again_only_once_the_first_press_is_over() {
    use std::sync::atomic::Ordering::Relaxed;
    let interrupt = Interrupt::manual();
    let now = Instant::now();
    let before = now
        .checked_sub(super::ONE_PRESS)
        .expect("a machine that is up");
    interrupt.pressed.store(true, Relaxed);
    assert!(!interrupt.pressed_again(now), "the same press");
    assert!(!interrupt.pressed_again(before), "nobody pressed since");
    interrupt.pressed.store(true, Relaxed);
    assert!(interrupt.pressed_again(before));
    assert!(!interrupt.pressed_again(before), "it counts once");
}
