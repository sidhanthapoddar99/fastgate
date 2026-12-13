//! An observed wait retires the run's tree on an interrupt before it returns.

use super::{Ended, Finished, Interrupt, Lease, Role, StartWait, planned};
use crate::machine::procs;
use crate::scope::Slice;
use std::ffi::OsString;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

const DISPATCH: &str = "observed-wait-launcher";

#[test]
fn subprocess() {
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|arg| arg == DISPATCH) {
        std::process::exit(crate::launch::launcher(&args[at + 1..]));
    }
}

#[test]
fn an_observed_wait_retires_the_tree_on_an_interrupt() {
    let root = tempfile::tempdir().expect("private store and payload files");
    let (_, mut lease, slice) = planned(root.path());
    let interrupt = Interrupt::manual();
    let ready = root.path().join("ready");
    let began = Instant::now();
    let (finished, payload) = std::thread::scope(|scope| {
        let payload = scope.spawn(|| {
            let pin = pin_payload(&ready);
            interrupt.asked.store(true, Ordering::Relaxed);
            pin
        });
        let finished = run(&mut lease, &interrupt, &sleeper(&ready), root.path());
        (finished, payload.join().expect("payload pin"))
    });
    assert_retired(&finished, &payload, &slice, began);
}

#[test]
fn an_observed_wait_reports_a_command_that_ends_on_its_own() {
    let root = tempfile::tempdir().expect("private store");
    let (_, mut lease, slice) = planned(root.path());
    let interrupt = Interrupt::manual();
    let argv = ["/bin/sh", "-c", "exit 7"].map(OsString::from).to_vec();
    let finished = run(&mut lease, &interrupt, &argv, root.path());
    assert!(
        matches!(finished.ended, Ended::Exited(status) if status.code() == Some(7)),
        "{finished:?}"
    );
    assert_eq!(finished.left, 0);
    assert!(!slice.dir().exists(), "the run's slice retired");
}

fn run(lease: &mut Lease, interrupt: &Interrupt, argv: &[OsString], root: &Path) -> Finished {
    let wait = StartWait::For(Duration::from_secs(10));
    lease.launcher = Some(helper());
    lease
        .run_to_end(
            argv,
            wait,
            (Role::Command, interrupt),
            |cmd| {
                cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root);
            },
            |_| |_: &Path| {},
        )
        .expect("the run settles")
        .expect("the payload starts")
}

fn assert_retired(finished: &Finished, payload: &rustix::fd::OwnedFd, slice: &Slice, at: Instant) {
    assert!(
        matches!(finished.ended, Ended::Cancelled(Some(_))),
        "{finished:?}"
    );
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
                "launch::tests::observed_wait::subprocess",
                "--quiet",
                "--test-threads=1",
                "--",
                DISPATCH,
            ]
            .map(OsString::from),
        )
        .collect()
}

/// A payload that writes its PID, then sleeps far past every wait here.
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
