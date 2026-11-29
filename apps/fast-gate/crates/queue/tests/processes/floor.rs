//! The floor while a run works: its command is ended when available memory falls below the floor,
//! or cannot be read, after the run was admitted.

use super::{helper, id, serial};
use fast_gate_queue::store::Stage;
use fast_gate_queue::{Class, Ended, Launch, Wait};
use std::path::Path;
use std::time::{Duration, Instant};

/// Runs `sleep 30` under a lease whose watch reads `meminfo`, and once the command runs, lets
/// `change` alter that file. Returns how the run ended and how long it took.
fn run_then(dir: &Path, change: impl FnOnce(&Path) + Send + 'static) -> (Ended, Duration) {
    let meminfo = dir.join("meminfo");
    std::fs::write(&meminfo, "MemAvailable: 33554432 kB\n").expect("32 GiB free");
    let mut q = helper::queue(dir);
    q.meminfo = meminfo.clone();
    let request = helper::request("r", "p", Class::Suite, 1);
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("a lease");
    let began = Instant::now();
    let Launch::Started(started) = lease
        .launch(&["sleep".into(), "30".into()], |_| {})
        .expect("launch")
    else {
        panic!("no cancel was asked for");
    };
    let store = q.store.clone();
    let watcher = std::thread::spawn(move || {
        let end = Instant::now() + Duration::from_secs(10);
        while store
            .launch_record(&id("r"))
            .expect("a readable record")
            .is_none_or(|r| r.stage != Stage::Running)
        {
            assert!(Instant::now() < end, "the command never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        change(&meminfo);
    });
    let finished = started.wait().expect("the run ends");
    watcher.join().expect("the watcher");
    (finished.ended, began.elapsed())
}

#[test]
fn a_drop_below_the_floor_after_admission_stops_the_run() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let (ended, took) = run_then(dir.path(), |m| {
        std::fs::write(m, "MemAvailable: 524288 kB\n").expect("512 MiB free, below 1 GiB");
    });
    let Ended::Retired(why) = ended else {
        panic!("{ended:?}");
    };
    assert!(why.contains("below the floor of 1.0 GiB"), "{why}");
    assert!(
        took < Duration::from_secs(10),
        "stopped at once, not after 30 s: {took:?}"
    );
}

#[test]
fn an_unreadable_reading_stops_the_run() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let (ended, took) = run_then(dir.path(), |m| std::fs::remove_file(m).expect("rm"));
    let Ended::Retired(why) = ended else {
        panic!("{ended:?}");
    };
    assert!(why.contains("could not be read"), "{why}");
    assert!(took < Duration::from_secs(10), "{took:?}");
}
