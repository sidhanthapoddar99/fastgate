//! A run of one Rust target takes the threads, and their memory, that a peer gives back.

use super::*;
use crate::queue::{Bg, held::hold_script};
use fastgate_fake_systemd::{FakeSystemd, Rule};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A run of one Rust target of `cases` cases that starts while `peer` holds eleven of the twelve
/// threads, with the memory `settings` give it. `peer` ends once the first case is done. Gives the
/// cases that ran and when `peer` had ended.
fn beside_a_peer_that_ends(cases: usize, settings: &[(&str, &str)]) -> (Vec<Span>, f64) {
    let sample = workspace(&rust("big"), &[("big", 0, cases)]);
    let root = sample.dir.path();
    let args = [
        "queue",
        "exec",
        "--run",
        "peer",
        "--threads",
        "11",
        "--memory",
        "128MiB",
        "--",
        "/bin/bash",
        "-c",
        &hold_script(),
    ];
    let peer = Bg::held(&sample, &args, &[FIXED_QUEUE]);
    let mut run = sample.kept_command();
    let run = run
        .env(FIXED_QUEUE.0, FIXED_QUEUE.1)
        .envs(settings.iter().copied())
        .args(["run", "big", "--json"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("the run starts");
    let end = Instant::now() + Duration::from_secs(60);
    while !root.join("case-times").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(peer);
    let ended = now();
    let output = run.wait_with_output().expect("the run ends");
    let (doc, exit) = crate::common::document(&output);
    assert_eq!(exit, 0, "{doc}");
    (spans(root, "case-times"), ended)
}

/// A focused run has one target and so no coordinator. It starts on the one thread its peer leaves
/// free, and its cases take the others within seconds once the peer is gone.
#[test]
fn a_run_of_one_target_takes_the_threads_a_peer_gives_back() {
    if guard_off() {
        return;
    }
    let (cases, ended) = beside_a_peer_that_ends(60, &[("FG_TEST_COLD_MEMORY_MIB", "12288")]);
    assert_eq!(cases.len(), 60);
    let before: Vec<_> = cases.iter().filter(|c| c.to < ended).cloned().collect();
    assert_eq!(most(&before, 0.0), 1, "beside the peer: {cases:?}");
    // On a busy machine a short case can end before the eighth has started.
    let after = most(&cases, ended);
    assert!(
        (4..=8).contains(&after),
        "12 GiB hold 8 cases of 1.5, not {after}: {cases:?}"
    );
}

/// Nothing measured it, so it starts with the memory for its one thread. Each thread it takes later
/// brings its memory along, or its cases would stay as narrow as the run started.
#[test]
fn the_threads_a_run_takes_later_bring_their_memory() {
    if guard_off() {
        return;
    }
    let (cases, ended) = beside_a_peer_that_ends(
        60,
        &[
            ("FG_TEST_COLD_MEMORY_MIB", "2048"),
            ("FG_TEST_THREAD_MEMORY_MIB", "1536"),
        ],
    );
    assert_eq!(cases.len(), 60);
    let before: Vec<_> = cases.iter().filter(|c| c.to < ended).cloned().collect();
    assert_eq!(most(&before, 0.0), 1, "beside the peer: {cases:?}");
    // On twelve threads the rest takes little more than a second.
    let after = most(&cases, ended);
    assert!(after >= 4, "{after} at once: {cases:?}");
}

fn now() -> f64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.expect("a clock").as_secs_f64()
}

/// The kernel has the higher limit before the run may use it, and systemd can take its time to say
/// so. The cases that start meanwhile start as always. When the answer comes too late for the run to
/// take the memory, the run asks again at its next look, and its cases then spread out.
#[test]
fn cases_start_while_the_limit_of_their_run_goes_up() {
    if guard_off() {
        return;
    }
    let slow = [
        (".slice", 1_000, 14),
        (".scope", 1_000, 14),
        (".slice", 2_500, 80),
    ];
    for (unit, held_ms, count) in slow {
        let held = Arc::new(Mutex::new(None));
        let set = held.clone();
        let raise = Rule::on("SetUnitProperties")
            .and(move |call| call.first.as_ref().is_some_and(|name| name.ends_with(unit)))
            .after(move |_| {
                let mut first = set.lock().unwrap();
                if first.is_none() {
                    let from = now();
                    std::thread::sleep(Duration::from_millis(held_ms));
                    *first = Some((from, now()));
                }
            });
        let bus = FakeSystemd::start(vec![raise]).expect("fake bus");
        let memory = [
            ("FG_TEST_COLD_MEMORY_MIB", "2048"),
            ("FG_TEST_THREAD_MEMORY_MIB", "1536"),
        ];
        let settings: Vec<_> = memory.into_iter().chain(bus.env()).collect();
        let (cases, _) = beside_a_peer_that_ends(count, &settings);
        assert_eq!(cases.len(), count, "{unit} {held_ms} ms: {cases:?}");
        let (from, to) = held.lock().unwrap().expect("a raised limit");
        assert!(
            cases.iter().any(|case| (from..to).contains(&case.from)),
            "{unit} {held_ms} ms, {from} to {to}: {cases:?}"
        );
        if count > 14 {
            let after = most(&cases, to);
            assert!(after >= 4, "{after} at once after {to}: {cases:?}");
        }
    }
}
