//! A Rust target's report counts its cases' CPU and says where its time went.

use super::{burning, project, run};
use fastgate_base::test_wait::HUNG;
use serde_json::Value;
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, Instant};

fn measured(target: &Value) -> bool {
    target["peak_scope"] == "cgroup slice"
}

#[test]
fn two_busy_cases_count_their_cpu_and_the_phases_are_reported_apart() {
    let sample = project(&burning(60, &["burns_one", "burns_two"]));
    let report = run(&sample, 0);
    let target = &report["targets"][0];
    let phases = &target["phases"];
    assert!(phases["build_ms"].is_u64(), "Cargo built: {report}");
    // Another test's Cargo may hold the shared package cache for a moment, so only its
    // presence is certain here.
    assert!(
        phases["lock_wait_ms"].is_u64(),
        "Cargo was watched: {report}"
    );
    let test_ms = phases["test_ms"].as_u64().expect("cases ran");
    assert!(test_ms >= 550, "a case alone took 0.6 s of CPU: {report}");
    assert_eq!(
        report["phases"], *phases,
        "one target is the whole run: {report}"
    );
    if !measured(target) {
        assert!(target["cpu_ms"].is_null() && phases["build_cpu_ms"].is_null());
        return;
    }
    // The cases ran outside the target's cgroup; their 1.2 s count all the same.
    assert_eq!(target["write_source"], "proc/self/io", "{target}");
    assert!(target["write_bytes"].is_u64(), "{target}");
    assert!(target["write_reason"].is_null(), "{target}");
    let cpu = target["cpu_ms"].as_u64().expect("measured CPU");
    assert!(cpu >= 1_150, "both cases' CPU is counted: {report}");
    let build_cpu = phases["build_cpu_ms"].as_u64().expect("measured build CPU");
    assert!(build_cpu < cpu, "{report}");
    // How many cores that is on average depends on what else the machine does.
    let width = target["effective_width"].as_f64().expect("a width");
    let wall = target["wall_ms"].as_f64().expect("the target's time");
    let used = cpu as f64 / wall;
    assert!((width - used).abs() < 0.1, "{used} cores in use: {report}");
}

#[test]
fn a_held_cargo_lock_is_reported_as_lock_wait() {
    let sample = project(&burning(1, &["burns_one", "burns_two"]));
    let root = sample.dir.path();
    let dir = root.join("target/debug");
    fs::create_dir_all(&dir).expect("target directory");
    let lock = File::create(dir.join(".cargo-lock")).expect("Cargo's artifact lock");
    lock.lock().expect("hold the lock");
    let inode = lock.metadata().expect("lock metadata").ino();
    let releaser = std::thread::spawn(move || {
        let deadline = Instant::now() + HUNG;
        while !waited_on(inode) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(800));
        drop(lock);
    });
    let report = run(&sample, 0);
    releaser.join().expect("the lock was released");
    let phases = &report["targets"][0]["phases"];
    let waited = phases["lock_wait_ms"].as_u64().expect("Cargo was watched");
    assert!(waited >= 700, "Cargo waited on the held lock: {report}");
    let build = phases["build_ms"].as_u64().expect("Cargo built");
    assert!(waited <= build, "the wait is part of the build: {report}");
    let test = phases["test_ms"].as_u64().expect("cases ran");
    let wall = report["targets"][0]["wall_ms"]
        .as_f64()
        .expect("the target's time");
    assert!(
        (build + test) as f64 <= wall,
        "no build is testing: {report}"
    );
    assert_eq!(report["phases"]["lock_wait_ms"], waited, "{report}");
}

/// Whether a process waits on the flock of the file with `inode`: `/proc/locks` lists a waiter
/// after `->`.
fn waited_on(inode: u64) -> bool {
    let suffix = format!(":{inode} ");
    fs::read_to_string(Path::new("/proc/locks")).is_ok_and(|locks| {
        locks
            .lines()
            .any(|line| line.contains("->") && line.contains(&suffix))
    })
}
