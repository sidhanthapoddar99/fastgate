mod blocked_checkout;
mod cancel_job;
mod cutoff_wait;
mod startup_ack;

use super::*;
use crate::machine::Machine;
use crate::store::{Liveness, liveness};
use crate::{Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, Wait};

pub(crate) fn planned(root: &Path) -> (Store, Lease, Slice) {
    planned_in_layout(root, false)
}

fn planned_in_layout(root: &Path, jobs: bool) -> (Store, Lease, Slice) {
    assert!(scope::available(), "the monitor proof needs a user manager");
    use std::os::unix::fs::DirBuilderExt;
    let private = root.join("fastgate");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .expect("private runtime");
    let store = Store::at(&private.join("queue")).expect("store");
    let store = if jobs {
        store
            .activate_jobs()
            .expect("activate jobs")
            .store()
            .expect("v2 store")
    } else {
        store
    };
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

fn fixture_queue(store: &Store) -> Queue {
    use fastgate_config::amount::Amount;

    let mut limits = Limits::from_config(&Default::default()).expect("limits");
    limits.reserve_cpu = Amount::Count(0);
    limits.disk_floor = Amount::Count(0);
    limits.edit_lane = 0;
    let mut queue = Queue::new(store.clone(), limits);
    queue.scopes = false;
    queue.probe = Probe::Fixed(Machine::fixed(2, 128 << 30, 128 << 30));
    queue
}

fn fixture_request(root: &Path, run: RunId, threads: u32) -> Request {
    Request {
        run,
        project: "fixture".into(),
        worktree: root.to_owned(),
        target: "fixture".into(),
        class: Class::Suite,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: threads,
            threads_max: threads,
            memory: 256 << 20,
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
    let end = Instant::now() + Duration::from_secs(5);
    while pending.exists() {
        assert!(Instant::now() < end, "cleanup never settled {}", slice.name);
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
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
    let end = Instant::now() + Duration::from_secs(5);
    while pending.exists() {
        assert!(
            Instant::now() < end,
            "the never-submitted claim remained after cleanup"
        );
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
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
            .mark_launching(Some(&slice), &registration, ack, None, None)
            .expect("claim before submit")
    );
    let pending = check_monitor(&store, lease.run(), &slice, ack, SliceOwnership::claim(ack));

    let fault = lease
        .submit_slice(
            &slice,
            &registration,
            ack,
            Some(Instant::now()),
            None,
            || {
                panic!("the expired starter must not call the manager");
            },
        )
        .expect_err("startup expired");
    assert!(fault.cause.contains("deadline"), "{fault:?}");
    check_monitor(&store, lease.run(), &slice, ack, SliceOwnership::claim(ack));
    assert_released_without_create(&store, lease, &pending, root.path());
    assert!(!slice.dir().exists());
}

#[test]
fn a_manager_client_spawn_failure_frees_the_grant() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned_in_layout(root.path(), true);
    let id = lease.run().clone();
    let mut submitted = None;
    let fault = lease
        .launch_with_creator(
            &["true".into()],
            StartWait::No,
            None,
            |_| panic!("the launcher must not run after spawn failure"),
            |slice, ack, cap, weight| {
                let pending = check_submission(&store, &id, slice, ack);
                submitted = Some((ack.to_owned(), pending));
                slice.create_with_client(
                    Command::new(root.path().join("missing-busctl")),
                    ack,
                    cap,
                    weight,
                )
            },
        )
        .expect_err("the manager executable is missing");
    assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
    let (ack, pending) = submitted.expect("submission was marked before spawning");
    check_monitor(&store, &id, &slice, &ack, SliceOwnership::claim(&ack));
    assert_released_without_create(&store, lease, &pending, root.path());
    assert!(!slice.dir().exists());
}

fn busctl_reply(reply: &str) -> Command {
    let mut busctl = Command::new("/bin/sh");
    busctl.args(["-c", r#"printf '%s\n' "$1" >&2; exit 1"#, "busctl", reply]);
    busctl
}

fn fake_create_reply(
    store: &Store,
    lease: &mut Lease,
    reply: impl FnOnce(&Slice) -> String,
) -> String {
    let run = lease.run().clone();
    let mut submitted = None;
    let fault = lease
        .launch_with_creator(
            &["true".into()],
            StartWait::No,
            None,
            |_| panic!("a refused create cannot spawn its launcher"),
            |slice, ack, cap, weight| {
                check_submission(store, &run, slice, ack);
                submitted = Some(ack.to_owned());
                slice.create_with_client(busctl_reply(&reply(slice)), ack, cap, weight)
            },
        )
        .expect_err("the manager rejected the call");
    assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
    submitted.expect("the submission was recorded")
}

#[test]
fn a_definite_create_refusal_releases_the_grant_without_a_slice() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned_in_layout(root.path(), true);
    let ack = fake_create_reply(&store, &mut lease, |slice| {
        format!("Call failed: Invalid unit name or type: {}", slice.name)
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
fn a_cancelled_lane_records_its_definite_create_refusal() {
    let root = tempfile::tempdir().expect("private store");
    let (store, lease, slice) = planned_in_layout(root.path(), true);
    let id = lease.record().ticket.registration();
    let ack_path = reserve_ack(&store, &id).expect("reserve the receipt");
    let ack = ack_name(&ack_path);
    assert!(
        lease
            .mark_launching(Some(&slice), &id, ack, None, None)
            .expect("claim before submit")
    );
    let cutoff = MonotonicDeadline::after(Duration::from_secs(10)).expect("lane cutoff");
    let update = lane_start::Update {
        store: &store,
        registration: &id,
        ack,
        slice: &slice,
        cutoff,
        job_input: None,
    };

    let fault = lease
        .submit_slice(&slice, &id, ack, cutoff.instant(), Some(update), || {
            check_submission(&store, &id.run, &slice, ack);
            let admission = store.admission().expect("cancel while submitting");
            store.mark_cancel(&id.run, Some(id.seq)).expect("cancel");
            admission.release().expect("release admission");
            let reply = format!("Call failed: Unit {} is masked.", slice.name);
            slice.create_with_client(busctl_reply(&reply), ack, 256 << 20, scope::EDIT_WEIGHT)
        })
        .expect_err("the manager rejected the call");
    assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
    let pending = check_monitor(&store, &id.run, &slice, ack, SliceOwnership::claim(ack));
    assert_released_without_create(&store, lease, &pending, root.path());
}

#[test]
fn cancelling_a_lane_before_submission_prevents_the_create() {
    let root = tempfile::tempdir().expect("private store");
    let (store, lease, slice) = planned_in_layout(root.path(), true);
    let id = lease.record().ticket.registration();
    let ack_path = reserve_ack(&store, &id).expect("reserve the receipt");
    let ack = ack_name(&ack_path);
    assert!(
        lease
            .mark_launching(Some(&slice), &id, ack, None, None)
            .expect("claim before submit")
    );
    let admission = store.admission().expect("cancel before submitting");
    store.mark_cancel(&id.run, Some(id.seq)).expect("cancel");
    admission.release().expect("release admission");

    let cutoff = MonotonicDeadline::after(Duration::from_secs(10)).expect("lane cutoff");
    let update = lane_start::Update {
        store: &store,
        registration: &id,
        ack,
        slice: &slice,
        cutoff,
        job_input: None,
    };
    let result = lease
        .submit_slice(&slice, &id, ack, cutoff.instant(), Some(update), || {
            panic!("a cancelled lane must not call the manager")
        })
        .expect("cancel during launch returns no submission");
    assert_eq!(result, None);
    let pending = check_monitor(&store, &id.run, &slice, ack, SliceOwnership::claim(ack));
    assert_released_without_create(&store, lease, &pending, root.path());
}

#[test]
fn an_unknown_create_reply_keeps_the_grant_charged() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned_in_layout(root.path(), true);
    let ack = fake_create_reply(&store, &mut lease, |slice| {
        format!(
            "Call failed: Unit {} was already loaded or has a fragment file.",
            slice.name
        )
    });
    let pending = check_submission(&store, lease.run(), &slice, &ack);
    assert_pending_charge(&store, lease, &pending);
    store.cleanup();
    assert!(pending.is_file());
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
        let end = Instant::now() + Duration::from_secs(10);
        while !ready.exists() {
            assert!(Instant::now() < end, "the dependency did not start");
            std::thread::sleep(Duration::from_millis(20));
        }
        held
    }

    fn submit(&self, slice: &Slice, ack: &str) -> SliceOwnership {
        let claim = scope::description(ack);
        let output = Command::new("busctl")
            .args([
                "--user",
                "--timeout=3s",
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
    let interrupt = Interrupt {
        asked: Default::default(),
        signals: Vec::new(),
    };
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
    assert!(!slice.dir().exists());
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
            None,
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
        speculative: false,
        slice: Some(slice.clone()),
        ack: root.path().join("fixture.ack"),
        began: Instant::now(),
        startup: StartTimers::begin(StartWindow::No),
        foreground: None,
        progress: None,
        warnings: Vec::new(),
    };
    let settled = with_blocked_pin(|end| started.settle(Some(end), None, None, None, &|| false));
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
                let pending = check_submission(&store, &id, planned, ack);
                submitted = Some((ack.to_owned(), cap, weight, pending));
                panic!("starter lost after sending before the reply");
            },
        );
    }));
    assert!(died.is_err());
    let (ack, cap, weight, pending) = submitted.expect("a claim preceded submission");
    assert_pending_charge(&store, lease, &pending);
    store.cleanup();
    assert!(pending.is_file(), "a late create is still possible");
    let fault = full_width(&store, root.path()).expect_err("the pending grant must still count");
    assert_eq!(fault.code.id, code::WOULD_WAIT.id, "{fault:?}");
    let _monitor = Monitor::accepted(&slice, &ack, cap, weight);
    removed(&store, &slice, &pending);
    assert_eq!(
        full_width(&store, root.path())
            .expect("the grant was freed")
            .threads(),
        2
    );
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
                let pending = check_submission(&store, &id, planned, ack);
                assert_old_admits(&old, root.path(), "old-while-live");
                accepted = Some((Monitor::accepted(&slice, ack, cap, weight), pending));
                Err(RunError::Unconfirmed(std::io::Error::other("lost reply")))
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
    const LEGACY_GLOBAL_FILE: &str = "config.toml";
    let home = root.join("home");
    std::fs::create_dir_all(&home).expect("fixture home");
    std::fs::write(
        home.join(LEGACY_GLOBAL_FILE),
        "[reserve]\ndisk-floor = '0KiB'\n",
    )
    .expect("fixture disk reserve");
    let output = Command::new(old)
        .env("FASTGATE_PRIVATE_QUEUE", root)
        .env("FASTGATE_HOME", home)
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
