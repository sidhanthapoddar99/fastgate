//! A wait bounded by its caller's cutoff and interrupt retires the run's tree before it returns.

use super::{Ended, Finished, Interrupt, Launch, Lease, StartWait, planned};
use crate::machine::procs;
use crate::scope::Slice;
use fastgate_base::deadline::MonotonicDeadline;
use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const DISPATCH: &str = "cutoff-wait-launcher";

#[test]
fn subprocess() {
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|arg| arg == DISPATCH) {
        std::process::exit(crate::launch::launcher(&args[at + 1..]));
    }
}

#[test]
fn a_limited_wait_retires_the_tree_at_its_cutoff() {
    let root = tempfile::tempdir().expect("private store and payload files");
    let (_, mut lease, slice) = planned(root.path());
    let interrupt = quiet();
    let ready = root.path().join("ready");
    let began = Instant::now();
    let cutoff = MonotonicDeadline::after(Duration::from_secs(3)).expect("cutoff");
    let (finished, payload) = std::thread::scope(|scope| {
        let payload = scope.spawn(|| pin_payload(&ready));
        let finished = start(&mut lease, &interrupt, sleeper(&ready), root.path())
            .wait_observed_until(cutoff, &interrupt, |_| {})
            .expect("the cutoff retires the run");
        (finished, payload.join().expect("payload pin"))
    });
    assert!(began.elapsed() >= Duration::from_secs(3), "{finished:?}");
    let timing = finished.payload_timing.expect("scoped payload timing");
    assert!(!timing.exited_before(cutoff), "{timing:?}");
    assert_retired(&finished, &payload, &slice, began);
}

#[test]
fn the_live_cutoff_kills_the_payload_while_admission_is_held() {
    let root = tempfile::tempdir().expect("private store and payload files");
    let (store, mut lease, slice) = planned(root.path());
    let interrupt = quiet();
    let ready = root.path().join("ready");
    let began = Instant::now();
    let cutoff = MonotonicDeadline::after(Duration::from_secs(4)).expect("cutoff");
    let mut argv = sleeper(&ready);
    argv[2] = r#"trap '' TERM; printf '%s\n' "$$" > "$1"; exec sleep 60"#.into();
    let (finished, payload, exited) = std::thread::scope(|scope| {
        let measured = scope.spawn(|| {
            let pin = pin_payload(&ready);
            let admission = store
                .admission()
                .expect("lock admission after the hook starts");
            assert!(!cutoff.expired(), "admission was taken before the cutoff");
            let allowance = cutoff.remaining() + Duration::from_secs(1);
            let exited = procs::exited_within(&pin, allowance).expect("watch the hook exit");
            drop(admission);
            (pin, exited)
        });
        let wait = StartWait::LiveUntil(cutoff);
        let finished = start_with(&mut lease, &interrupt, argv, root.path(), wait)
            .wait_observed_until(cutoff, &interrupt, |_| {})
            .expect("the cutoff retires the run");
        let (pin, exited) = measured.join().expect("payload observation");
        (finished, pin, exited)
    });
    assert!(
        exited,
        "the payload survived its cutoff while admission was held"
    );
    let timing = finished.payload_timing.expect("observed live payload exit");
    assert!(!timing.exited_before(cutoff), "{timing:?}");
    assert_zero_left(&finished, &payload, &slice, began);
}

#[test]
fn a_limited_wait_retires_the_tree_on_an_interrupt() {
    let root = tempfile::tempdir().expect("private store and payload files");
    let (_, mut lease, slice) = planned(root.path());
    let interrupt = quiet();
    let ready = root.path().join("ready");
    let began = Instant::now();
    let cutoff = MonotonicDeadline::after(Duration::from_secs(60)).expect("cutoff");
    let (finished, payload) = std::thread::scope(|scope| {
        let payload = scope.spawn(|| {
            let pin = pin_payload(&ready);
            interrupt.asked.store(true, Ordering::Relaxed);
            pin
        });
        let finished = start(&mut lease, &interrupt, sleeper(&ready), root.path())
            .wait_observed_until(cutoff, &interrupt, |_| {})
            .expect("the interrupt retires the run");
        (finished, payload.join().expect("payload pin"))
    });
    assert_retired(&finished, &payload, &slice, began);
}

#[test]
fn a_limited_wait_reports_a_command_that_ends_before_its_cutoff() {
    let root = tempfile::tempdir().expect("private store");
    let (_, mut lease, slice) = planned(root.path());
    let interrupt = quiet();
    let cutoff = MonotonicDeadline::after(Duration::from_secs(60)).expect("cutoff");
    let argv = ["/bin/sh", "-c", "exit 7"].map(OsString::from).to_vec();
    let finished = start(&mut lease, &interrupt, argv, root.path())
        .wait_observed_until(cutoff, &interrupt, |_| {})
        .expect("the run ends on its own");
    assert!(
        matches!(finished.ended, Ended::Exited(status) if status.code() == Some(7)),
        "{finished:?}"
    );
    assert_eq!(finished.left, 0);
    let timing = finished.payload_timing.expect("scoped payload timing");
    assert!(timing.exited_before(cutoff), "{timing:?}");
    assert!(timing.elapsed().as_millis() <= u128::from(finished.wall_ms));
    assert!(!slice.dir().exists(), "the run's slice retired");
}

fn quiet() -> Interrupt {
    Interrupt {
        asked: Default::default(),
        signals: Vec::new(),
    }
}

fn start(
    lease: &mut Lease,
    interrupt: &Interrupt,
    argv: Vec<OsString>,
    root: &Path,
) -> Box<super::Started> {
    let wait = StartWait::For(Duration::from_secs(10));
    start_with(lease, interrupt, argv, root, wait)
}

fn start_with(
    lease: &mut Lease,
    interrupt: &Interrupt,
    argv: Vec<OsString>,
    root: &Path,
    wait: StartWait,
) -> Box<super::Started> {
    lease.launcher = Some(helper());
    match lease.launch_observed(&argv, wait, interrupt, |cmd| {
        cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root);
    }) {
        Ok(Launch::Started(started)) => started,
        other => panic!("the payload did not start: {other:?}"),
    }
}

fn assert_retired(finished: &Finished, payload: &rustix::fd::OwnedFd, slice: &Slice, at: Instant) {
    assert!(
        matches!(finished.ended, Ended::Cancelled(Some(_))),
        "{finished:?}"
    );
    assert_zero_left(finished, payload, slice, at);
}

fn assert_zero_left(
    finished: &Finished,
    payload: &rustix::fd::OwnedFd,
    slice: &Slice,
    at: Instant,
) {
    assert_eq!(finished.left, 0);
    assert!(procs::exited_within(payload, Duration::ZERO).expect("payload state"));
    assert!(!slice.dir().exists(), "the run's slice retired");
    assert!(at.elapsed() < Duration::from_secs(20), "{finished:?}");
}

fn helper() -> Vec<OsString> {
    [std::env::current_exe().unwrap().into_os_string()]
        .into_iter()
        .chain(
            [
                "--exact",
                "launch::tests::cutoff_wait::subprocess",
                "--quiet",
                "--test-threads=1",
                "--",
                DISPATCH,
            ]
            .map(OsString::from),
        )
        .collect()
}

/// A payload that writes its PID, then sleeps far past every cutoff here.
fn sleeper(ready: &Path) -> Vec<OsString> {
    [
        "/bin/sh",
        "-c",
        r#"printf '%s\n' "$$" > "$1"; exec sleep 60"#,
        "sleeper",
    ]
    .map(OsString::from)
    .into_iter()
    .chain([ready.as_os_str().to_owned()])
    .collect()
}

/// Waits for the payload's PID and pins it, so a reused PID cannot pass for it later.
fn pin_payload(ready: &Path) -> rustix::fd::OwnedFd {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(ready).unwrap_or_default();
        if let Some(pid) = text.strip_suffix('\n').and_then(|pid| pid.parse().ok()) {
            return procs::pin(pid).expect("pin the running payload");
        }
        assert!(Instant::now() < deadline, "the payload did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
}
