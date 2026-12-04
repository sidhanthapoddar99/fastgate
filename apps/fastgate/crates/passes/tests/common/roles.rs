//! What a child process does in each role. Each prints the lines its test waits for.

use super::procs::{DEADLINE, barrier, wait_for};
use super::{Unit, open, store_dir};
use fastgate_passes::{Attempt, Batch, Found, Miss, Step, Store};
use std::collections::HashSet;
use std::path::Path;

/// Units the many-writers test shares between its writers and readers.
pub const UNITS: u64 = 24;
/// Rounds each writer of the many-writers test publishes.
pub const ROUNDS: u64 = 4;
/// The file that stops the readers of the many-writers test.
pub const STOP: &str = "stop";
/// The file that lets a paused writer publish.
pub const RESUME: &str = "resume";

/// A unit whose refusal is written before any pass of it, so no reader may ever see its pass.
pub fn refused_first(unit: u64) -> bool {
    unit % 6 == 5
}

/// A unit whose refusal is written after its pass, so a reader may see the pass until then.
pub fn refused_later(unit: u64) -> bool {
    unit % 6 == 4
}

pub fn run(role: &str, root: &Path, arg: &str) {
    let dir = store_dir(root);
    let numbers: Vec<u64> = arg.split(',').filter_map(|n| n.parse().ok()).collect();
    match role {
        "publish" => publish(&open(&dir), Unit::new(numbers[0], numbers[1])),
        "publish-at-barrier" => publish_at_barrier(root, &dir, arg),
        "look-up" => look_up(&dir, &Unit::new(numbers[0], numbers[1])),
        "stop-at" => stop_at(&dir, arg, true),
        "try-unmanaged-publish" => stop_at(&dir, arg, false),
        "begin" => begin(&dir, numbers[0]),
        "open-at-barrier" => {
            barrier(root);
            println!("generation {}", open(&dir).generation());
        }
        "reset-at-barrier" => {
            let store = open(&dir);
            barrier(root);
            println!("reset {}", store.reset().expect("reset"));
        }
        "paused-writer" => paused_writer(root, &dir, numbers[0]),
        "writer" => writer(&open(&dir), numbers[0]),
        "reader" => reader(root, &open(&dir)),
        "ordinary-while-mark-locked" => ordinary_while_mark_locked(root, &dir),
        other => panic!("unknown role {other}"),
    }
}

fn publish(store: &Store, unit: Unit) {
    let attempt = store.begin(&unit.weak).expect("begin");
    publish_attempt(store, unit, attempt);
}

fn publish_attempt(store: &Store, unit: Unit, attempt: Attempt<'_>) {
    let published = store
        .publish(&unit.batch(), &[&attempt])
        .expect("publish")
        .expect("written");
    attempt.end().expect("end");
    println!("published {}", published.name);
}

/// `arg` is the unit's number, then the name of the run its pass records.
fn publish_at_barrier(root: &Path, dir: &Path, arg: &str) {
    let (n, run) = arg.split_once(',').expect("unit and run");
    let mut unit = Unit::new(n.parse().expect("unit"), 0);
    unit.record.run = run.to_owned();
    let store = open(dir);
    barrier(root);
    publish(&store, unit);
}

fn look_up(dir: &Path, unit: &Unit) {
    match super::look_up(&open(dir), &unit.key()) {
        Found::Pass(hit) => println!("found {}", hit.record.run),
        Found::Miss(miss) => println!("missed {miss}"),
    }
}

/// `arg` is the step to stop at, then the unit to publish.
fn stop_at(dir: &Path, arg: &str, managed: bool) {
    let (step, n) = arg.split_once(',').expect("step and unit");
    let store = open(dir);
    let unit = Unit::new(n.parse().expect("unit"), 0);
    let attempt = managed.then(|| store.begin(&unit.weak).expect("begin before publishing"));
    let mut stop = |at: Step| {
        if format!("{at:?}") == step {
            if managed {
                println!("at {step}");
            } else {
                println!("publication reached {step}");
            }
            hold();
        }
    };
    let tokens: Vec<_> = attempt.iter().collect();
    let result = store.publish_stepped(&unit.batch(), &tokens, &mut stop);
    if let Some(attempt) = attempt {
        result.expect("publish");
        attempt.end().expect("end after publication is durable");
    } else if let Err(error) = result {
        println!("publication rejected {}", error.code.id);
        return;
    }
    panic!("the writer passed {step} without stopping");
}

fn begin(dir: &Path, n: u64) {
    let store = open(dir);
    let attempt = store.begin(&Unit::new(n, 0).weak).expect("begin");
    println!("begun {}", attempt.id());
    hold();
}

fn paused_writer(root: &Path, dir: &Path, n: u64) {
    let store = open(dir);
    let unit = Unit::new(n, 0);
    let attempt = store.begin(&unit.weak).expect("begin before reset");
    println!("opened {}", store.generation());
    wait_for(&root.join(RESUME));
    publish_attempt(&store, unit, attempt);
}

/// Publishes a round of units at a time, writing refusals and attempts around them.
fn writer(store: &Store, id: u64) {
    for round in 0..ROUNDS {
        let chosen: Vec<(u64, Unit)> = (0..UNITS)
            .filter(|u| (u + id + round).is_multiple_of(4))
            .map(|u| (u, Unit::new(u, 0)))
            .collect();
        let mut batch = Batch::new();
        let mut attempts = Vec::new();
        for (n, unit) in &chosen {
            attempts.push(store.begin(&unit.weak).expect("begin"));
            if refused_first(*n) {
                store.refuse(&unit.key()).expect("refuse");
            }
            unit.add_to(&mut batch);
        }
        let tokens: Vec<_> = attempts.iter().collect();
        store.publish(&batch, &tokens).expect("publish");
        for (_, unit) in chosen.iter().filter(|(n, _)| refused_later(*n)) {
            store.refuse(&unit.key()).expect("refuse");
        }
        for attempt in attempts {
            attempt.end().expect("end");
        }
        println!("round {round}");
    }
    println!("wrote");
}

/// Looks every unit up until told to stop, checking that what it finds is right.
fn reader(root: &Path, store: &Store) {
    let units: Vec<Unit> = (0..UNITS).map(|u| Unit::new(u, 0)).collect();
    let mut refused = HashSet::new();
    let mut passes = 0u64;
    let mut views = 0u64;
    println!("reading");
    while !root.join(STOP).exists() || views < 3 {
        let view = store.segments().expect("view");
        assert!(view.skipped().is_empty(), "{:?}", view.skipped());
        for (n, unit) in (0..UNITS).zip(&units) {
            match view.pass_at(&unit.key(), 3_000).expect("look-up") {
                Found::Pass(hit) => {
                    assert_eq!(hit.record, unit.record, "unit {n}");
                    assert!(!refused_first(n), "unit {n} was refused before any pass");
                    assert!(!refused.contains(&n), "unit {n} hit after a refusal");
                    passes += 1;
                }
                Found::Miss(Miss::Refused) => {
                    refused.insert(n);
                }
                Found::Miss(Miss::Absent | Miss::Unresolved) => {}
                Found::Miss(other) => panic!("unit {n}: {other}"),
            }
            let trees = view.candidates(&unit.weak).expect("candidates");
            assert!(trees.iter().all(|t| *t == unit.shape.digest()), "unit {n}");
        }
        views += 1;
    }
    println!("checked {views} views, {passes} passes");
}

/// Every operation of a look-up and a publish, for a tracer to watch.
fn ordinary_while_mark_locked(root: &Path, dir: &Path) {
    let store = open(dir);
    let pending = Unit::new(2, 0);
    let attempt = store.begin(&pending.weak).expect("begin");
    barrier(root);
    println!("lockfree-start");
    store
        .publish(&pending.batch(), &[&attempt])
        .expect("publish");
    let unit = Unit::new(1, 0);
    let first = store.cut(&[unit.weak], &[]).expect("cut");
    let view = store.segments().expect("view");
    super::hit(view.pass_at(&unit.key(), 3_000).expect("look-up"));
    view.candidates(&unit.weak).expect("candidates");
    view.shape(&unit.shape.digest()).expect("shape");
    view.coverage(&unit.record.coverage).expect("coverage");
    let second = store.cut(&[unit.weak], &[unit.key()]).expect("cut");
    first
        .admits(&second, &unit.weak, &unit.key())
        .expect("admitted");
    println!("lockfree-done");
    wait_for(&root.join(RESUME));
    attempt.end().expect("end");
}

/// Holds the process until it is killed, or fails once the deadline passes.
fn hold() -> ! {
    std::thread::sleep(DEADLINE);
    panic!("the child was not killed in time");
}
