//! A look-up and a publish take no lock: a child that begins an attempt, publishes, ends it, takes
//! two cuts, looks a pass up with its tree and coverage, and refuses a key runs under strace, and the
//! trace holds no `flock` and no `fcntl` record lock.

use crate::common::procs::{command, start};
use crate::common::{open, store_dir};

const STRACE: &str = "/usr/bin/strace";

#[test]
fn a_look_up_and_a_publish_take_no_lock() {
    assert!(
        std::path::Path::new(STRACE).exists(),
        "this test needs strace at {STRACE}; a missing tracer must fail it, never pass it"
    );
    let place = crate::common::temp();
    // An existing store, so the child's open only reads the pointer.
    open(&store_dir(place.path()));
    let trace = place.path().join("trace");
    let child = command(place.path(), "every-operation", "");
    let mut traced = std::process::Command::new(STRACE);
    traced
        .args(["-f", "-qq", "-e", "trace=flock,fcntl", "-o"])
        .arg(&trace)
        .arg(child.get_program())
        .args(child.get_args());
    for (name, value) in child.get_envs() {
        if let Some(value) = value {
            traced.env(name, value);
        }
    }
    let mut run = start(traced);
    run.wait_line("done");
    run.succeed();

    let log = std::fs::read_to_string(&trace).expect("the trace");
    assert!(
        log.contains("fcntl("),
        "the tracer saw no call at all: {log}"
    );
    let locks: Vec<&str> = log
        .lines()
        .filter(|line| line.contains("flock(") || line.contains("SETLK"))
        .collect();
    assert!(
        locks.is_empty(),
        "a look-up or a publish took a lock: {locks:#?}"
    );
}
