use super::{Launch, Stage, StartWait, planned, read_ack};
use crate::machine::procs;
use crate::stalls;
use crate::store::Liveness;
use fastgate_base::deadline::MonotonicDeadline;
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

const DISPATCH: &str = "held-startup-ack-launcher";

#[test]
fn subprocess() {
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|arg| arg == DISPATCH) {
        std::process::exit(crate::launch::launcher(&args[at + 1..]));
    }
}

#[test]
fn a_stalled_startup_ack_retires_the_owned_launcher_and_keeps_the_charge() {
    let root = tempfile::tempdir().expect("private store and payload files");
    let (store, mut lease, _) = planned(root.path());
    lease.launcher = Some(helper());
    let wait = StartWait::For(Duration::from_secs(12));
    let ready = root.path().join("ready");
    let retire = root.path().join("retiring");
    let release = root.path().join("release");
    let Launch::Started(started) = lease
        .launch_with_memory_wait(&payload(&ready, &retire, &release), wait, |cmd| {
            cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path());
        })
        .expect("authorize the real launcher")
    else {
        panic!("unexpected cancellation");
    };
    let launcher = procs::pin(started.pid()).expect("pin the owned launcher");
    let ack = started.ack.clone();
    let registration = lease.registration();
    let payload_pid = started_payload(&ready);
    let payload = procs::pin(payload_pid).expect("pin the running payload");

    let ((fault, elapsed), resume) = stalls::with(stalls::Point::StartupAckRead, || {
        let began = Instant::now();
        let cutoff = MonotonicDeadline::after(Duration::from_millis(350)).unwrap();
        let fault = started
            .wait_until(cutoff)
            .expect_err("the stalled receipt cannot settle");
        (fault, began.elapsed())
    });
    assert_eq!(fault.exit_code(), 3);
    assert!(fault.cause.contains("read deadline elapsed"), "{fault:?}");
    assert!(elapsed < Duration::from_millis(1200), "{elapsed:?}");
    let record = store
        .launch_record(&registration.run)
        .unwrap()
        .expect("the waiter left the registration");
    assert_eq!(record.stage, Stage::Running);
    assert!(ack.is_file(), "uncertain retirement keeps its receipt");

    // An exited launcher could not deliver the payload's trap. Observe retirement while the
    // acknowledgement reader is still blocked and the payload still owns the charge.
    wait_for(&retire);
    lease
        .release()
        .expect("release the starter's own lease lock");
    assert_ne!(
        store.lease_liveness(&store.lease_path(&registration.run)),
        Liveness::Dead
    );
    std::fs::write(&release, b"").unwrap();
    resume.release();
    assert!(procs::exited_within(&launcher, Duration::from_secs(5)).unwrap());
    assert!(procs::exited_within(&payload, Duration::from_secs(1)).unwrap());
    let receipt = read_ack(&ack, registration.seq)
        .unwrap()
        .expect("retirement receipt");
    assert!(receipt.interrupted && receipt.end.is_some(), "{receipt:?}");
}

fn helper() -> Vec<OsString> {
    [std::env::current_exe().unwrap().into_os_string()]
        .into_iter()
        .chain(
            [
                "--exact",
                "launch::tests::startup_ack::subprocess",
                "--quiet",
                "--test-threads=1",
                "--",
                DISPATCH,
            ]
            .map(OsString::from),
        )
        .collect()
}

fn payload(ready: &Path, retiring: &Path, release: &Path) -> Vec<OsString> {
    [
        "/bin/sh",
        "-c",
        r#"trap 'touch "$2"; while [ ! -e "$3" ]; do sleep 0.02; done; exit 0' TERM
printf '%s\n' "$$" > "$1"
sleep 15 & wait"#,
        "hold-until-retirement",
    ]
    .into_iter()
    .map(OsString::from)
    .chain([ready, retiring, release].map(|path| path.as_os_str().to_owned()))
    .collect()
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !path.is_file() {
        assert!(
            Instant::now() < deadline,
            "{} did not arrive",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn started_payload(ready: &Path) -> u32 {
    wait_for(ready);
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let text = std::fs::read_to_string(ready).unwrap();
        if let Ok(pid) = text.trim().parse() {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "the payload did not write its PID"
        );
        std::thread::yield_now();
    }
}
