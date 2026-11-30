//! The floor while a run works: its command is ended when available memory falls below the floor,
//! or cannot be read, after the run was admitted.

use super::{helper, serial};
use fast_gate_queue::{Class, Ended, Launch, Wait};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

/// Runs `sleep 30` under a lease whose watch reads `meminfo`, and once the command runs, lets
/// `change` alter that file. The payload's normal exit bounds a failed retirement.
fn run_then(dir: &Path, change: impl FnOnce(&Path) + Send + 'static) -> Ended {
    let meminfo = dir.join("meminfo");
    std::fs::write(&meminfo, "MemAvailable: 33554432 kB\n").expect("32 GiB free");
    let mut q = helper::queue(dir);
    q.meminfo = meminfo.clone();
    let request = helper::request("r", "p", Class::Suite, 1);
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("a lease");
    let ready = dir.join("payload-started");
    let payload = [
        "sh".into(),
        "-c".into(),
        r#": > "$1" && exec sleep 30"#.into(),
        "floor-fixture".into(),
        ready.clone().into_os_string(),
    ];
    let Launch::Started(started) = lease.launch(&payload, |_| {}).expect("launch") else {
        panic!("no cancel was asked for");
    };
    let (alive, ended) = mpsc::channel::<()>();
    let watcher = std::thread::spawn(move || {
        loop {
            // The launch record can say Running while the payload is still gated.
            if ready.is_file() {
                change(&meminfo);
                break true;
            }
            if ended.recv_timeout(Duration::from_millis(10)) != Err(mpsc::RecvTimeoutError::Timeout)
            {
                break false;
            }
        }
    });
    let finished = started.wait();
    drop(alive);
    let changed = watcher.join().expect("the watcher");
    let ended = finished.expect("the run ends").ended;
    assert!(
        changed,
        "payload ended before its readiness marker: {ended:?}"
    );
    ended
}

#[test]
fn a_drop_below_the_floor_after_admission_stops_the_run() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let ended = run_then(dir.path(), |m| {
        let next = m.with_extension("next");
        std::fs::write(&next, "MemAvailable: 524288 kB\n").expect("512 MiB free, below 1 GiB");
        std::fs::rename(next, m).expect("replace the reading");
    });
    let Ended::Retired(why) = ended else {
        panic!("{ended:?}");
    };
    assert!(why.contains("below the floor of 1.0 GiB"), "{why}");
}

#[test]
fn an_unreadable_reading_stops_the_run() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let ended = run_then(dir.path(), |m| std::fs::remove_file(m).expect("rm"));
    let Ended::Retired(why) = ended else {
        panic!("{ended:?}");
    };
    assert!(why.contains("could not be read"), "{why}");
}

#[test]
fn a_capped_allocation_is_retired_with_an_observed_peak() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let meminfo = dir.path().join("meminfo");
    std::fs::write(&meminfo, "MemAvailable: 33554432 kB\n").expect("stable reading");
    let q = helper::queue(dir.path());
    let mut lease = q
        .admit(
            helper::request("allocate", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("a lease");
    let mut payload = helper::launcher();
    *payload.last_mut().expect("internal child mode") = "fgq-allocate".into();
    payload.push(meminfo.into());
    let Launch::Started(started) = lease.launch(&payload, |_| {}).expect("launch") else {
        panic!("not started")
    };
    let finished = started.wait().expect("settled");
    assert!(
        matches!(finished.ended, Ended::Retired(ref why) if why.contains("machine memory low"))
    );
    if q.scopes && fast_gate_queue::scope::available() {
        let peak = finished.measured.expect("peak on an aborted run").peak;
        assert!((4 << 20..64 << 20).contains(&peak), "{peak}");
    }
}
