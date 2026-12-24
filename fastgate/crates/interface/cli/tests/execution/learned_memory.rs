//! What a run gets before anything measured it, and what a stopped or a red run teaches the next.

use super::grant_pressure::{grants, sample};
use crate::common::fixture::lock;
use crate::common::{Sample, code, document, guard_off};
use serde_json::Value;
use std::fs;
use std::process::Stdio;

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

fn allow(sample: &Sample, memory: &str) {
    change(sample, "384MiB", memory);
}

fn change(sample: &Sample, from: &str, to: &str) {
    let path = sample.dir.path().join("fastgate.toml");
    let config = crate::common::project_text(&path).unwrap();
    assert!(config.contains(from), "{config}");
    crate::common::write_test_project(path, config.replace(from, to)).unwrap();
}

#[test]
fn a_run_stopped_at_its_first_cap_gets_twice_as_much_the_next_time() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = sample();
    allow(&sample, "2048MiB");
    sample.write("asked", "600");
    let (stopped, out) = sample.json(&["run", "work"]);
    assert_eq!(code(&out), 3, "{stopped}");
    let notes = stop_notes(&stopped);
    assert!(
        notes.contains(" for 512.0 MiB, and gets 1.0 GiB when that much is free"),
        "{notes}"
    );
    let (passed, out) = sample.json(&["run", "work"]);
    assert_eq!(code(&out), 0, "{passed}");
    let limits: Vec<u64> = grants(&sample).iter().map(|(hard, _)| *hard).collect();
    assert_eq!(limits, [512 * MIB, 1024 * MIB]);
}

#[test]
fn a_run_stopped_with_all_it_may_have_names_the_ways_out() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = sample();
    sample.write("asked", "420");
    let (stopped, out) = sample.json(&["run", "work"]);
    assert_eq!(code(&out), 3, "{stopped}");
    let notes = stop_notes(&stopped);
    for part in ["already had 384.0 MiB", "smaller `[reserve] memory`"] {
        assert!(notes.contains(part), "{part}: {notes}");
    }
    assert!(!notes.contains("the next run"), "{notes}");
}

/// There is no more memory for it, so the next run does less at once, and says why.
#[test]
fn a_run_stopped_with_all_it_may_have_gets_half_the_threads_the_next_time() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = sample();
    change(&sample, "[machine]", "[machine]\ncpu = \"4\"");
    change(&sample, "timeout", "parallel = true\ntimeout");
    sample.write("asked", "420");
    let (stopped, out) = sample.json(&["run", "work"]);
    assert_eq!(code(&out), 3, "{stopped}");
    let notes = stop_notes(&stopped);
    let says = "the run already had 384.0 MiB, about the most its limits allow, so the next run gets \
                at most 2 of its 4 threads";
    assert!(notes.contains(says), "{notes}");
    sample.write("asked", "100");
    for ends in ["at most 2 of 4 threads", ""] {
        let (passed, out) = sample.json(&["run", "work"]);
        assert_eq!(code(&out), 0, "{passed}");
        let found = passed["diagnostics"].as_array().into_iter().flatten();
        let fewer = found.filter(|item| item["code"] == "FG8039");
        let fewer: Vec<&str> = fewer.map(|item| item["cause"].as_str().unwrap()).collect();
        // The first one used so little that the memory holds all four.
        assert_eq!(fewer.len(), usize::from(!ends.is_empty()), "{passed}");
        assert!(fewer.iter().all(|why| why.contains(ends)), "{fewer:?}");
    }
}

/// Holds 480 MiB under a first cap of 512 MiB, long enough to be sampled.
fn holding(exit: u8) -> Sample {
    let sample = Sample::new();
    sample.write(
        "hold.py",
        "import sys, time\nheld = bytearray(480 << 20)\nheld[::4096] = b'x' * (len(held) // 4096)\n\
         time.sleep(1)\nsys.exit(int(sys.argv[1]))\n",
    );
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(format!(
            r#"
[target.work]
runner = "command"
timeout = "30s"
command = ["sh", "-c", 'echo "$FASTGATE_LEASE_MEMORY" >> granted; exec python3 hold.py {exit}']
"#
        )),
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
            let (doc, out) = sample.json(&["run", "work"]);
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
    let sample = Sample::new();
    let target = |own: &str, other: &str| {
        format!(
            r#"
[target.{own}]
runner = "command"
timeout = "20s"
command = ["sh", "-c", 'echo > {own}.started; n=0; until test -s {other}.started; do n=$((n+1)); test $n -lt 100 || exit 1; sleep 0.1; done']

[target.{own}-too]
runner = "command"
command = ["true"]
"#
        )
    };
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(format!(
            "[machine]\ncpu = \"4\"\nmemory = \"1200MiB\"\n{}{}",
            target("left", "right"),
            target("right", "left")
        )),
    );
    let runs = ["left", "right"].map(|name| {
        sample
            .command()
            .envs([THREAD_MEMORY, crate::common::FIXED_QUEUE])
            .args(["run", name, &format!("{name}-too"), "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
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
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(
            "[machine]\nmemory = \"2048MiB\"\n[target.heavy]\nrunner = \"rust\"\n",
        ),
    );
    sample.write("asked", "600");
    sample
}

/// Without the cache, because a case that fails while it is recorded has a second try.
fn run_rust(sample: &Sample) -> (Value, i32, usize) {
    let out = sample
        .kept_command()
        .args(["run", "heavy", "--no-cache", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    let tries = fs::read_to_string(sample.dir.path().join("tries")).unwrap();
    (doc, exit, tries.lines().count())
}

#[test]
fn a_build_stopped_at_its_first_cap_passes_the_next_time() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = rust_sample(true);
    let (doc, exit, _) = run_rust(&sample);
    assert_eq!(exit, 3, "{doc}");
    let notes = stop_notes(&doc);
    assert!(notes.contains("and gets 1.0 GiB when"), "{notes}");
    let (doc, exit, _) = run_rust(&sample);
    assert_eq!(exit, 0, "{doc}");
    let last = grants(&sample).last().map(|(hard, _)| *hard);
    assert_eq!(last, Some(1024 * MIB));
}

#[test]
fn a_stop_during_tests_is_not_run_again_in_the_same_command() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = rust_sample(false);
    let (doc, exit, tries) = run_rust(&sample);
    assert_eq!((exit, tries), (3, 1), "{doc}");
    let notes = stop_notes(&doc);
    assert!(notes.contains("and gets 1.0 GiB when"), "{notes}");
}
