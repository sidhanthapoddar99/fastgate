//! A run of one Rust target takes the threads, and their memory, that a peer gives back.

use super::*;
use crate::queue::{Bg, held::hold_script};
use fastgate_fake_systemd::{FakeSystemd, Rule};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A run of one Rust target of `cases` cases beside [`a_peer_that_ends`] once the first case is
/// done. Gives the cases that ran and when the peer had ended.
fn beside_a_peer_that_ends(cases: usize, settings: &[(&str, &str)]) -> (Vec<Span>, f64) {
    let sample = workspace(&rust("big"), &[("big", 0, cases)]);
    let (_, ended) = a_peer_that_ends(&sample, "case-times", settings);
    (spans(sample.dir.path(), "case-times"), ended)
}

/// A run of `big` in `sample` that starts while `peer` holds eleven of the twelve threads, with the
/// memory `settings` give it. `peer` ends once `begun` tells of the first work that is done. Gives
/// the run's report and when `peer` had ended.
fn a_peer_that_ends(sample: &Sample, begun: &str, settings: &[(&str, &str)]) -> (Value, f64) {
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
    let peer = Bg::held(sample, &args, &[FIXED_QUEUE]);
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
    while !root.join(begun).exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(peer);
    let ended = now();
    let output = run.wait_with_output().expect("the run ends");
    let (doc, exit) = crate::common::document(&output);
    assert_eq!(exit, 0, "{doc}");
    (doc, ended)
}

/// The memory of one compiler job for the thread that a run starts with, and for each it takes later.
const JOB_MEMORY: [(&str, &str); 2] = [
    ("FG_TEST_COLD_MEMORY_MIB", "2048"),
    ("FG_TEST_THREAD_MEMORY_MIB", "2048"),
];

/// The build scripts of `sample` that ran, with how many ran at once before and after `peer` ended.
fn a_build_beside_a_peer(sample: &Sample) -> (Value, usize, usize, Vec<Span>) {
    let (doc, ended) = a_peer_that_ends(sample, "build-times", &JOB_MEMORY);
    let jobs = spans(sample.dir.path(), "build-times");
    let before: Vec<_> = jobs.iter().filter(|job| job.to < ended).cloned().collect();
    (doc, most(&before, 0.0), most(&jobs, ended), jobs)
}

/// Cargo starts on the one thread that is free. Its build takes the others while it runs, as cases
/// do, and the report says how wide it was.
#[test]
fn a_build_that_runs_takes_the_threads_that_a_peer_gives_back() {
    if guard_off() {
        return;
    }
    let sample = workspace(&rust("big"), &[("big", 40, 1)]);
    let (doc, before, after, jobs) = a_build_beside_a_peer(&sample);
    assert_eq!((jobs.len(), before), (40, 1), "{jobs:?}");
    assert!((4..=12).contains(&after), "{after} at once: {jobs:?}");
    let told = &target(&doc, "big")["compiler_jobs"];
    assert_eq!(told["start"], 1, "{doc}");
    assert!(
        told["most"].as_u64() >= Some(after as u64),
        "{after}: {doc}"
    );
}

/// A project that asks for fewer compiler jobs than the run has threads by then gets those.
#[test]
fn a_build_grows_no_further_than_the_job_count_of_the_project() {
    if guard_off() {
        return;
    }
    let config = format!("{}[target.big.env]\nCARGO_BUILD_JOBS = '3'\n", rust("big"));
    let sample = workspace(&config, &[("big", 24, 1)]);
    let (_, before, after, jobs) = a_build_beside_a_peer(&sample);
    assert_eq!((jobs.len(), before, after), (24, 1, 3), "{jobs:?}");
}

/// The words of `wrap` start before Cargo and can close every descriptor they do not know. The build
/// grows all the same, and no compiler warns of a jobserver that it cannot reach.
#[test]
fn a_build_grows_behind_a_wrap_that_closes_descriptors() {
    if guard_off() {
        return;
    }
    let config = format!(
        "{}wrap = ['bash', '-c', 'for n in {{3..20}}; do exec {{n}}>&-; done; exec \"$@\"', 'bash']\n",
        rust("big")
    );
    let sample = workspace(&config, &[("big", 40, 1)]);
    let (doc, before, after, jobs) = a_build_beside_a_peer(&sample);
    assert_eq!((jobs.len(), before), (40, 1), "{jobs:?}");
    assert!((4..=12).contains(&after), "{after} at once: {jobs:?}");
    let log = target(&doc, "big")["log"].as_str().expect("a log");
    let log = std::fs::read_to_string(log).expect("the target's log");
    assert!(!log.contains("jobserver"), "{log}");
}

/// A job count that the words of `wrap` set is the build's own, so it does not grow.
#[test]
fn a_build_keeps_the_job_count_that_its_wrap_sets() {
    if guard_off() {
        return;
    }
    let config = format!("{}wrap = ['env', 'CARGO_BUILD_JOBS=2']\n", rust("big"));
    let sample = workspace(&config, &[("big", 24, 1)]);
    let (.., jobs) = a_build_beside_a_peer(&sample);
    assert_eq!((jobs.len(), most(&jobs, 0.0)), (24, 2), "{jobs:?}");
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
