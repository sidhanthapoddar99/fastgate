//! Ordinary publication and lookup stay lock-free during a mark mutation.

use crate::common::procs::{GO, command, start};
use crate::common::roles::RESUME;
use crate::common::{Unit, open, store_dir};
use rustix::fs::{FlockOperation, flock};
use std::fs::{self, File};

const STRACE: &str = "/usr/bin/strace";

#[test]
fn a_look_up_and_a_publish_take_no_lock() {
    assert!(
        std::path::Path::new(STRACE).exists(),
        "this test needs strace at {STRACE}; a missing tracer must fail it, never pass it"
    );
    let place = crate::common::temp();
    let dir = store_dir(place.path());
    let store = open(&dir);
    let seed = Unit::new(1, 0);
    let attempt = store.begin(&seed.weak).expect("begin seed");
    store
        .publish(&seed.batch(), &[&attempt])
        .expect("seed pass");
    attempt.end().expect("finish seed");
    let trace = place.path().join("trace");
    let child = command(place.path(), "ordinary-while-mark-locked", "");
    let mut traced = std::process::Command::new(STRACE);
    traced
        .args(["-f", "-qq", "-e", "trace=flock,fcntl,write", "-o"])
        .arg(&trace)
        .arg(child.get_program())
        .args(child.get_args());
    for (name, value) in child.get_envs() {
        if let Some(value) = value {
            traced.env(name, value);
        }
    }
    let mut run = start(traced);
    run.wait_line("waiting");
    let refused = dir.join(format!("gen-{}/refused", store.generation()));
    let guard = File::open(&refused).expect("open the generation lock");
    flock(&guard, FlockOperation::LockExclusive).expect("hold the mark lock");
    let mark = File::create_new(refused.join(Unit::new(3, 0).key().hex())).expect("refuse a key");
    fs::write(place.path().join(GO), []).expect("start the traced operations");
    run.wait_line("lockfree-done");
    drop(guard);
    mark.sync_all().expect("flush the refusal");
    fs::write(place.path().join(RESUME), []).expect("let the child end its attempt");
    run.succeed();

    let log = std::fs::read_to_string(&trace).expect("the trace");
    let (_, calls) = log
        .split_once(r#""lockfree-start\n""#)
        .expect("traced start");
    let (calls, _) = calls
        .split_once(r#""lockfree-done\n""#)
        .expect("traced end");
    let locks: Vec<&str> = calls
        .lines()
        .filter(|line| line.contains("flock(") || line.contains("SETLK"))
        .collect();
    assert!(
        locks.is_empty(),
        "a look-up or a publish took a lock: {locks:#?}"
    );
}
