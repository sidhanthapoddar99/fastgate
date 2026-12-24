//! A gate that is stopped at its own memory limit asks once more, for at least twice as much.

use crate::common::{Sample, guard_off};
use serde_json::Value;
use std::fs;

const MIB: u64 = 1 << 20;
/// The first ask of a test alone is this and 256 MiB.
const COLD: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "256");

/// Holds `asked` MiB in all. The kernel slows a program that comes near the limit of a gate, so
/// many of them take the memory at once and reach it within seconds.
const TAKES: &str = r#"
import mmap, os, sys
from pathlib import Path

with open("tried", "a") as tried:
    tried.write(os.environ["FASTGATE_LEASE_MEMORY"] + "\n")
PARTS = 32
size = (int(Path("asked").read_text()) << 20) // PARTS
flags = mmap.MAP_PRIVATE | mmap.MAP_ANONYMOUS | mmap.MAP_POPULATE
ready, took = os.pipe()
over, done = os.pipe()
for _ in range(PARTS):
    if os.fork() == 0:
        os.close(done)
        held = mmap.mmap(-1, size, flags)
        os.write(took, b"x")
        os.close(took)
        os.read(over, 1)
        os._exit(0)
os.close(took)
held = 0
while part := os.read(ready, PARTS):
    held += len(part)
sys.exit(held != PARTS)
"#;

fn project(memory: &str, asked: &str) -> Sample {
    project_with("", memory, asked)
}

/// A project whose test takes `asked` MiB, after a lint that counts its runs.
fn project_with(target: &str, memory: &str, asked: &str) -> Sample {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &crate::common::bounded(format!(
            r#"
[share]
memory = "{memory}"

[target.checked]
runner = "command"
rung = "lint"
command = ["sh", "-c", "echo ran >> linted"]

[target.typed]
runner = "command"
rung = "typecheck"
command = ["true"]

[target.work]
runner = "command"
command = ["python3", "takes.py"]
timeout = "60s"
{target}"#
        )),
    );
    sample.write("takes.py", TAKES);
    sample.write("asked", asked);
    for ignored in [".gitignore", ".fastignore"] {
        sample.write(ignored, "/linted\n/tried\n");
    }
    crate::common::commit(sample.dir.path(), "a test that takes memory");
    sample
}

fn gate(sample: &Sample, more: &[&str]) -> (Value, i32) {
    let args = [&["gate", "--all", "--json"], more].concat();
    let out = sample.kept_command().args(args).envs([COLD]).output();
    crate::common::document(&out.expect("the binary runs"))
}

/// The cause of each diagnostic with this `code`, and what it says beside it.
fn said(doc: &Value, code: &str) -> Vec<(String, String)> {
    let found = doc["diagnostics"].as_array().into_iter().flatten();
    found
        .filter(|item| item["code"] == code)
        .map(|item| (item["cause"].as_str().unwrap().into(), item.to_string()))
        .collect()
}

/// How often the lint ran, and the memory of the grant each time the test started, in MiB.
fn ran(sample: &Sample) -> (usize, Vec<u64>) {
    let read = |name| fs::read_to_string(sample.dir.path().join(name)).expect("it ran");
    let tried = read("tried");
    let mib = |line: &str| line.parse::<u64>().expect("bytes") / MIB;
    (
        read("linted").lines().count(),
        tried.lines().map(mib).collect(),
    )
}

const ONCE_MORE: &str = "the gate was stopped at its memory limit of 512.0 MiB, so it asked once \
                         more, for at least 1.0 GiB";

#[test]
fn a_gate_stopped_at_its_limit_asks_once_more_and_ends_green() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project("4096MiB", "600");
    let (doc, exit) = gate(&sample, &[]);
    assert_eq!(exit, 0, "{doc}");
    let told = said(&doc, "FG8038");
    assert_eq!(told.len(), 1, "{doc}");
    assert_eq!(told[0].0, ONCE_MORE);
    // What had passed before the stop is not run again.
    assert_eq!(ran(&sample), (1, vec![512, 1024]), "{doc}");
    // The tests of the next gate need as much, so it asks for that from the start.
    let (doc, exit) = gate(&sample, &["--no-cache"]);
    assert_eq!(exit, 0, "{doc}");
    assert!(said(&doc, "FG8038").is_empty(), "{doc}");
    let (_, tried) = ran(&sample);
    assert!(tried.len() == 3 && tried[2] > 600, "{tried:?}: {doc}");
}

#[test]
fn a_gate_stopped_twice_ends_there_and_the_next_one_asks_for_more() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project("4096MiB", "1200");
    let (doc, exit) = gate(&sample, &[]);
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(said(&doc, "FG8038").len(), 1, "{doc}");
    let [(cause, whole)] = said(&doc, "FG8011").try_into().expect("one refusal");
    assert_eq!(
        cause,
        "the gate was stopped again at its memory limit of 1.0 GiB"
    );
    for part in ["and gets 2.0 GiB when that much is free", "fastgate gate"] {
        assert!(whole.contains(part), "{part}: {whole}");
    }
    assert_eq!(ran(&sample), (1, vec![512, 1024]), "{doc}");
    let (doc, exit) = gate(&sample, &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(ran(&sample), (1, vec![512, 1024, 2048]), "{doc}");
}

#[test]
fn a_gate_stopped_with_all_it_may_have_names_the_ways_out() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project("512MiB", "600");
    let (doc, exit) = gate(&sample, &[]);
    assert_eq!(exit, 3, "{doc}");
    assert!(said(&doc, "FG8038").is_empty(), "{doc}");
    let [(cause, whole)] = said(&doc, "FG8011").try_into().expect("one refusal");
    assert_eq!(
        cause,
        "the gate was stopped at its memory limit of 512.0 MiB"
    );
    for part in ["already had 512.0 MiB", "fewer threads", "`[share] memory`"] {
        assert!(whole.contains(part), "{part}: {whole}");
    }
    assert_eq!(ran(&sample), (1, vec![512]), "{doc}");
}

#[test]
fn a_failing_test_stays_red_after_the_second_ask() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let wrong = r#"
[target.wrong]
runner = "command"
command = ["sh", "-c", "until [ -s tried ]; do sleep 0.05; done; exit 1"]
"#;
    let sample = project_with(wrong, "4096MiB", "900");
    let (doc, exit) = gate(&sample, &["--set", "test.fail-fast=false"]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(said(&doc, "FG8038").len(), 1, "{doc}");
    assert_eq!(ran(&sample), (1, vec![768, 1536]), "{doc}");
}
