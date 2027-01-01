//! What a run gets before anything measured it, and what a stopped or a red run teaches the next.

use super::grant_pressure::{checks, grants, sample};
use crate::common::fixture::lock;
use crate::common::{Sample, code, commit, document, guard_off};
use fastgate_lang_rust::builds::notes::SlotNote;
use fastgate_store::{CacheShare, Home, Located, ProjectId, Source};
use fastgate_workspace::config::{Find, LoadOptions};
use serde_json::Value;
use std::fs;

const MIB: u64 = 1 << 20;
const THREAD_MEMORY: (&str, &str) = ("FG_TEST_THREAD_MEMORY_MIB", "512");

/// The notes of the one memory stop that `doc` reports.
fn stop_notes(doc: &Value) -> String {
    doc["diagnostics"]
        .as_array()
        .and_then(|found| found.iter().find(|item| item["code"] == "FG8024"))
        .map(|stop| stop["notes"].to_string())
        .unwrap_or_else(|| panic!("no memory stop: {doc}"))
}

/// How often `doc` says that the run was stopped for memory and ran once more.
fn repeats(doc: &Value) -> usize {
    let found = doc["diagnostics"].as_array().into_iter().flatten();
    found.filter(|item| item["code"] == "FG8038").count()
}

#[test]
fn a_run_stopped_twice_ends_there_and_the_next_one_gets_twice_as_much() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = sample();
    sample.machine("memory=4096MiB");
    sample.write("asked", "1200");
    let (stopped, out) = sample.json(&["run", "api.work"]);
    assert_eq!(code(&out), 3, "{stopped}");
    assert_eq!(repeats(&stopped), 1, "{stopped}");
    let notes = stop_notes(&stopped);
    assert!(
        notes.contains(" for 1.0 GiB, and gets 2.0 GiB when that much is free"),
        "{notes}"
    );
    let (passed, out) = sample.json(&["run", "api.work"]);
    assert_eq!(code(&out), 0, "{passed}");
    assert_eq!(repeats(&passed), 0, "{passed}");
    let limits: Vec<u64> = grants(&sample).iter().map(|(hard, _)| *hard).collect();
    assert_eq!(limits, [512 * MIB, 1024 * MIB, 2048 * MIB]);
}

#[test]
fn a_run_stopped_with_all_it_may_have_names_the_ways_out() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = sample();
    sample.write("asked", "420");
    let (stopped, out) = sample.json(&["run", "api.work"]);
    assert_eq!(code(&out), 3, "{stopped}");
    let notes = stop_notes(&stopped);
    for part in ["already had 384.0 MiB", "smaller `reserve.memory`"] {
        assert!(notes.contains(part), "{part}: {notes}");
    }
    assert!(!notes.contains("the next run"), "{notes}");
}

/// There is no more memory for it, so it does less at once, and after the second stop the next run
/// does still less and says why.
#[test]
fn a_run_stopped_with_all_it_may_have_gets_half_the_threads_the_next_time() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = sample();
    sample.config(&[("boundaries/api.yaml", &checks(true, "true"))]);
    sample.machine("cpu=4 memory=384MiB");
    sample.write("asked", "420");
    let (stopped, out) = sample.json(&["run", "api.work"]);
    assert_eq!(code(&out), 3, "{stopped}");
    assert_eq!(repeats(&stopped), 1, "{stopped}");
    let notes = stop_notes(&stopped);
    let says = "the run already had 384.0 MiB, about the most its limits allow, so the next run gets \
                at most 1 of its 2 threads";
    assert!(notes.contains(says), "{notes}");
    sample.write("asked", "100");
    let (passed, out) = sample.json(&["run", "api.work"]);
    assert_eq!(code(&out), 0, "{passed}");
    let found = passed["diagnostics"].as_array().into_iter().flatten();
    let fewer = found.filter(|item| item["code"] == "FG8039");
    let fewer: Vec<&str> = fewer.map(|item| item["cause"].as_str().unwrap()).collect();
    assert_eq!(fewer.len(), 1, "{passed}");
    assert!(fewer[0].contains("at most 1 of 4 threads"), "{fewer:?}");
}

/// Holds 480 MiB under a first cap of 512 MiB, long enough to be sampled.
fn holding(exit: u8) -> Sample {
    let api = format!(
        r#"paths: ['**']
custom:
  work:
    type: test
    run: [sh, -c, 'echo "$FASTGATE_LEASE_MEMORY" >> granted; exec python3 hold.py {exit}']
    reads: []
    limit: 30s
"#
    );
    let sample = Sample::with_config(&[("boundaries/api.yaml", &api)]);
    sample.write(
        "hold.py",
        "import sys, time\nheld = bytearray(480 << 20)\nheld[::4096] = b'x' * (len(held) // 4096)\n\
         time.sleep(1)\nsys.exit(int(sys.argv[1]))\n",
    );
    sample
}

#[test]
fn a_red_run_teaches_its_peak_as_a_green_one_does() {
    if guard_off() {
        return;
    }
    for exit in [0, 1] {
        let sample = holding(exit);
        for _ in 0..2 {
            let (doc, out) = sample.json(&["run", "api.work"]);
            assert_eq!(code(&out), i32::from(exit), "{doc}");
        }
        let granted: Vec<u64> = fs::read_to_string(sample.dir.path().join("granted"))
            .unwrap()
            .lines()
            .map(|line| line.parse().unwrap())
            .collect();
        assert_eq!(granted[0], 512 * MIB);
        // The peak and a quarter, with a little more for the interpreter.
        assert!((600 * MIB..700 * MIB).contains(&granted[1]), "{granted:?}");
    }
}

/// Four threads and 1200 MiB for the project. Each run may grow to 1 GiB on its two threads, so a
/// run that took all of that would leave the other one waiting, where 512 MiB each had fitted.
#[test]
fn two_first_runs_at_once_both_start_on_a_small_share() {
    if guard_off() {
        return;
    }
    let target = |own: &str, other: &str| {
        format!(
            "
  {own}: {{ type: test, run: [sh, waits.sh, {own}, {other}], reads: [], limit: 20s }}
  {own}-too: {{ type: test, run: ['true'], reads: [] }}"
        )
    };
    let targets = target("left", "right") + &target("right", "left");
    let api = format!("paths: ['**']\ncustom:{targets}\n");
    let sample = Sample::with_config(&[("boundaries/api.yaml", &api)]);
    sample.machine("cpu=4 memory=1200MiB");
    sample.write(
        "waits.sh",
        "echo > $1.started; n=0; until test -s $2.started; do n=$((n+1)); \
         test $n -lt 100 || exit 1; sleep 0.1; done\n",
    );
    let runs = ["left", "right"].map(|name| {
        crate::common::busy::piped(
            sample
                .command()
                .envs([THREAD_MEMORY, crate::common::FIXED_QUEUE])
                .args([
                    "run",
                    &format!("api.{name}"),
                    &format!("api.{name}-too"),
                    "--json",
                ]),
        )
    });
    for run in runs {
        let (doc, exit) = document(&run.wait_with_output().unwrap());
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["admission"]["threads"], 2, "{doc}");
        assert_eq!(doc["admission"]["memory_bytes"], 600 * MIB, "{doc}");
    }
}

/// A Rust target that takes 600 MiB under a first cap of 512 MiB, in its build script or a test.
fn rust_sample(in_build: bool) -> Sample {
    let sample = sample();
    let root = sample.dir.path();
    // A tool the kernel killed fails its build, so the script fails when its payload was killed.
    let take = r#"use std::io::Write;
    println!("cargo::rerun-if-changed=asked");
    let mut log = std::fs::File::options().create(true).append(true).open("tries").unwrap();
    writeln!(log, "try").unwrap();
    let _ = std::fs::remove_file("quiet-kill");
    let done = std::process::Command::new("python3").arg("payload.py").status().unwrap();
    assert!(done.success() && !std::path::Path::new("quiet-kill").exists());"#;
    let (build, test) = if in_build { (take, "") } else { ("", take) };
    sample.write(
        "Cargo.toml",
        "[package]\nname = \"heavy\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    lock(root, "heavy");
    sample.write("build.rs", &format!("fn main() {{\n{build}\n}}\n"));
    sample.write(
        "src/lib.rs",
        &format!("#[test]\nfn works() {{\n{test}\n}}\n"),
    );
    let api = "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
               test: { heavy: {} }\n";
    sample.config(&[("boundaries/api.yaml", api)]);
    sample.machine("memory=2048MiB");
    sample.write("asked", "600");
    sample
}

/// Without the cache, because a case that fails while it is recorded has a second try.
fn run_rust(sample: &Sample) -> (Value, i32, usize) {
    let out = sample
        .kept_command()
        .args(["run", "api.heavy", "--no-cache", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    let tries = fs::read_to_string(sample.dir.path().join("tries")).unwrap();
    (doc, exit, tries.lines().count())
}

/// A stop during the build, and one during the tests.
#[test]
fn a_rust_run_stopped_at_its_first_cap_passes_in_the_same_command() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    for in_build in [true, false] {
        let sample = rust_sample(in_build);
        let (doc, exit, tries) = run_rust(&sample);
        assert_eq!(exit, 0, "in the build: {in_build}: {doc}");
        assert_eq!(repeats(&doc), 1, "{doc}");
        assert_eq!(tries, 2, "in the build: {in_build}: {doc}");
        let last = grants(&sample).last().map(|(hard, _)| *hard);
        assert_eq!(last, Some(1024 * MIB));
    }
}

/// Holds its memory for long enough to be measured.
const HOLD: &str = "\
import time
held = bytearray(1300 << 20)
held[::4096] = b'x' * (len(held) // 4096)
time.sleep(4)
";

/// The note of `api.heavy` that it runs without extra tests, as a run two days ago left it.
fn old_note(sample: &Sample) -> (SlotNote, u64) {
    let root = sample.dir.path();
    let file = Find::File(root.join(".fastgate/fastgate.yaml"));
    let loaded = fastgate_workspace::config::load(&LoadOptions::files_only(file)).unwrap();
    let located = Located {
        path: sample.home.path().join("fastgate"),
        source: Source::Variable,
    };
    let project = ProjectId::from_git_common_dir(&root.join(".git").canonicalize().unwrap());
    let home = Home::open(&located).unwrap();
    let (notes, _) = home.cache_dir(CacheShare::Builds, &project).unwrap();
    let note = SlotNote::new(&notes, &loaded, "api.heavy");
    let from = fastgate_base::time::now_ms() - 2 * 86_400_000;
    note.save(from).unwrap();
    let why = sample.json(&["why", "api.heavy"]).0;
    assert!(why["own_slots"].is_string(), "the note counts: {why}");
    (note, from)
}

/// The tests use 1300 MiB, so twice as many at once fit a machine of 4 GiB and not one of 2.25 GiB,
/// which still holds the 2 GiB that one compiler job of a gate has to get.
#[test]
fn a_group_goes_on_without_extra_tests_while_they_would_not_fit() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let run = ["run", "api.heavy"].as_slice();
    for (command, memory, goes_on) in [
        (run, 2304, true),
        (run, 4096, false),
        (&["gate", "--all"], 2304, true),
    ] {
        let sample = rust_sample(false);
        sample.write("payload.py", HOLD);
        sample.write(".gitignore", "/target\n/tries\n");
        commit(sample.dir.path(), "a crate");
        sample.machine(&format!("memory={memory}MiB"));
        let (note, old) = old_note(&sample);
        let out = sample
            .kept_command()
            .args(command)
            .args(["--no-cache", "--json"])
            .env("FG_TEST_COLD_MEMORY_MIB", "2048")
            .output()
            .unwrap();
        let (doc, exit) = document(&out);
        assert_eq!(exit, 0, "{doc}");
        let (from, _) = note.active(fastgate_base::time::now_ms()).expect("a note");
        assert_eq!(from > old, goes_on, "{command:?} on {memory} MiB: {doc}");
    }
}
