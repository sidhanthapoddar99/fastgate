//! A gate that is stopped at its own memory limit runs once more: with at least twice as much, or on
//! half of its threads when it had all that it may have.

use crate::common::busy::piped;
use crate::common::{Sample, assert_json_exit, guard_off, stdout};
use fastgate_base::test_wait::until;
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

const MIB: u64 = 1 << 20;
/// The first ask of a test alone is this and 256 MiB.
const COLD: (&str, &str) = ("FG_TEST_COLD_MEMORY_MIB", "256");

/// Holds `asked` MiB in all, or that much for each of its threads. The kernel slows a program that comes near the limit of a gate, so
/// many of them take the memory at once and reach it within seconds. It then keeps the memory for a
/// while, because fastgate samples what a gate uses ten times a second.
const TAKES: &str = r#"
import mmap, os, sys, time
from pathlib import Path

with open("tried", "a") as tried:
    threads = os.environ["FASTGATE_LEASE_THREADS"]
    tried.write(os.environ["FASTGATE_LEASE_MEMORY"] + " " + threads + "\n")
asked, *each = Path("asked").read_text().split()
asked = int(asked) * (int(threads) if each else 1)
once = len(Path("tried").read_text().splitlines()) == 1
while Path("held" if once else "held-again").exists():
    time.sleep(0.02)
PARTS = 32
size = (asked << 20) // PARTS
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
if held != PARTS:
    sys.exit(1)
time.sleep(0.5)
"#;

fn project(machine: &str, asked: &str) -> Sample {
    project_with("", machine, asked)
}

/// A project whose test takes `asked` MiB, after a lint that counts its runs. `more` is what stands
/// below that test in its boundary: another option of it, or another check.
fn project_with(more: &str, machine: &str, asked: &str) -> Sample {
    let api = format!(
        "\
paths: ['**']
custom:
  checked: {{ type: lint, run: [sh, -c, echo ran >> linted], reads: [] }}
  typed: {{ type: typecheck, run: ['true'], reads: [] }}
  work:
    type: test
    run: [python3, takes.py]
    reads: []
    limit: 60s
{more}"
    );
    let ignored = "/linted\n/tried\n/held*\n/early\n";
    let config = [
        ("boundaries/api.yaml", api.as_str()),
        (".fastignore", ignored),
    ];
    let sample = Sample::with_config(&config);
    sample.machine(machine);
    sample.write("takes.py", TAKES);
    sample.write("asked", asked);
    sample.write(".gitignore", ignored);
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

fn read(sample: &Sample, name: &str) -> String {
    fs::read_to_string(sample.dir.path().join(name)).expect("it ran")
}

/// The memory and the threads of the grant each time the test started.
fn grants(sample: &Sample) -> Vec<(u64, u64)> {
    let tried = read(sample, "tried");
    let number = |text: &str| text.parse::<u64>().expect("a number");
    let grant = |line: &str| line.split_once(' ').map(|(a, b)| (number(a), number(b)));
    tried
        .lines()
        .map(|line| grant(line).expect("both"))
        .collect()
}

/// How often the lint ran, and the memory of the grant each time the test started, in MiB.
fn ran(sample: &Sample) -> (usize, Vec<u64>) {
    let tried = grants(sample).into_iter().map(|(memory, _)| memory / MIB);
    (read(sample, "linted").lines().count(), tried.collect())
}

/// How often the run graph and the passes said the same of the test, in a run of it alone.
fn compared(sample: &Sample) -> Vec<(String, u64)> {
    let args = ["run", "api.work", "--json"];
    let out = sample.kept_command().args(args).envs([COLD]).output();
    let (doc, exit) = crate::common::document(&out.expect("the binary runs"));
    assert_eq!(exit, 0, "{doc}");
    let counts = doc["run_graph"].as_object().into_iter().flatten();
    let counts = counts.filter_map(|(name, count)| Some((name.clone(), count.as_u64()?)));
    counts.filter(|(_, count)| *count > 0).collect()
}

/// The memory of each grant that the gate says it held, in MiB, in the order of their times.
fn started(doc: &Value) -> Vec<u64> {
    let held = doc["widths"]["entries"].as_array().expect("a grant");
    let at = |width: &Value| width["at_ms"].as_u64().expect("a time");
    assert!(held.is_sorted_by_key(at), "{doc}");
    let started = held.iter().filter(|width| width["kind"] == "started");
    let mib = |width: &Value| width["memory_bytes"].as_u64().expect("bytes") / MIB;
    started.map(mib).collect()
}

const ONCE_MORE: &str = "the gate was stopped at its memory limit of 512.0 MiB, so it asked once \
                         more, for at least 1.0 GiB";

#[test]
fn a_gate_stopped_at_its_limit_asks_once_more_and_ends_green() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project("memory=4096MiB", "600");
    let (doc, exit) = gate(&sample, &[]);
    assert_eq!(exit, 0, "{doc}");
    let told = said(&doc, "FG8038");
    assert_eq!(told.len(), 1, "{doc}");
    assert_eq!(told[0].0, ONCE_MORE);
    // What had passed before the stop is not run again.
    assert_eq!(ran(&sample), (1, vec![512, 1024]), "{doc}");
    // The first round ended in the run graph too, so it says of the work what the passes say.
    assert_eq!(compared(&sample), [("both_reuse".to_owned(), 1)]);
    assert_eq!(started(&doc), [512, 1024], "{doc}");
    // The tests of the next gate need as much, so it asks for that from the start.
    let (doc, exit) = gate(&sample, &["--no-cache"]);
    assert_eq!(exit, 0, "{doc}");
    assert!(said(&doc, "FG8038").is_empty(), "{doc}");
    let (_, tried) = ran(&sample);
    assert!(tried.len() == 3 && tried[2] > 600, "{tried:?}: {doc}");
}

/// One who watches sees one gate: a line says why it begins again, and what had passed by then
/// counts as done.
#[test]
fn a_gate_that_asks_once_more_says_why_and_counts_what_had_passed() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let early = "  early: { type: test, run: [sh, early.sh], reads: [] }\n";
    let sample = project_with(early, "memory=4096MiB", "900");
    sample.write(
        "early.sh",
        "while [ -e held-early ]; do sleep 0.02; done; echo ran >> early\n",
    );
    for held in ["held", "held-early", "held-again"] {
        sample.write(held, "");
    }
    let free = |name| fs::remove_file(sample.dir.path().join(name)).expect("the test goes on");
    let asks = |args: &[&str]| {
        let out = sample.kept_command().args(args).arg("--json").output();
        assert_json_exit(&out.expect("the binary runs"), 0)
    };
    // The state of each test, and whether it has started.
    let tests = || {
        let doc = asks(&["queue"]);
        let rows = doc["queue"]["running"][0]["targets"].as_array().cloned();
        let rows = rows.into_iter().flatten().filter(|t| t["rung"].is_null());
        rows.map(|t| (json!([t["name"], t["state"]]), t["started_ms"].is_u64()))
            .collect::<Vec<_>>()
    };
    let stored = || asks(&["cache", "status"])["projects"][0]["pass_bytes"].as_u64();
    let args = ["gate", "--all"];
    let gate = piped(sample.kept_command().args(args).envs([COLD]));
    until("both tests run", || {
        let rows = tests();
        rows.len() == 2 && rows.iter().all(|(_, started)| *started)
    });
    let before = stored();
    free("held-early");
    until("the pass of `api.early` is stored", || stored() > before);
    free("held");
    let tried = || fs::read_to_string(sample.dir.path().join("tried")).unwrap_or_default();
    until("the test runs again", || tried().lines().count() == 2);
    let passed = (json!(["api.early", "passed"]), false);
    until("the queue shows it", || {
        let rows = tests();
        rows.contains(&passed) && rows.iter().any(|(row, on)| row[0] == "api.work" && *on)
    });
    free("held-again");
    let out = gate.wait_with_output().expect("the gate ends");
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let said: Vec<_> = (text.lines())
        .filter_map(|line| line.strip_prefix("fastgate gate: "))
        .collect();
    assert_eq!(said.len(), 2, "{text}");
    assert!(said[0].starts_with("2 checks with tests · "), "{text}");
    let again = "the gate was stopped at its memory limit of 768.0 MiB, so it asked once more, \
                 for at least 1.5 GiB";
    assert_eq!(said[1], again, "{text}");
    let early = fs::read_to_string(sample.dir.path().join("early")).expect("it ran");
    assert_eq!(early, "ran\n");
}

#[test]
fn a_gate_stopped_twice_ends_there_and_the_next_one_asks_for_more() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = project("memory=4096MiB", "1200");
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

/// The advice names the limit that stopped it: the one of its own command line, or the reserve,
/// which is the only one a config can set.
#[test]
fn a_gate_stopped_with_all_it_may_have_names_the_ways_out() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let (own, reserve) = ("larger `--max-memory`", "smaller `reserve.memory`");
    for (machine, args, named, other) in [
        ("memory=512MiB", &[][..], reserve, own),
        (
            "memory=4096MiB",
            &["--max-memory", "512MiB"][..],
            own,
            reserve,
        ),
    ] {
        let sample = project(machine, "600");
        let (doc, exit) = gate(&sample, args);
        assert_eq!(exit, 3, "{doc}");
        assert!(said(&doc, "FG8038").is_empty(), "{doc}");
        let [(cause, whole)] = said(&doc, "FG8011").try_into().expect("one refusal");
        assert_eq!(
            cause,
            "the gate was stopped at its memory limit of 512.0 MiB"
        );
        for part in ["already had 512.0 MiB", named] {
            assert!(whole.contains(part), "{part}: {whole}");
        }
        assert!(!whole.contains(other), "{whole}");
        assert_eq!(ran(&sample), (1, vec![512]), "{doc}");
    }
}

/// There is no more memory for it, so it does less at once. The next gate goes by what each of its
/// threads used then.
#[test]
fn a_gate_stopped_with_all_it_may_have_runs_once_more_on_half_its_threads() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let machine = "cpu=4 memory=512MiB";
    let sample = project_with("    parallel: true\n", machine, "200 each");
    let (doc, exit) = gate(&sample, &[]);
    assert_eq!(exit, 0, "{doc}");
    let [(cause, _)] = said(&doc, "FG8038").try_into().expect("one line");
    let once_more = "the gate was stopped at its memory limit of 512.0 MiB, about the most its \
                     limits allow, so it ran once more on at most 2 of its 4 threads";
    assert_eq!(cause, once_more);
    assert!(said(&doc, "FG8039").is_empty(), "{doc}");
    let all = 512 * MIB;
    assert_eq!(grants(&sample), [(all, 4), (all, 2)], "{doc}");
    let (doc, exit) = gate(&sample, &["--no-cache"]);
    assert_eq!(exit, 0, "{doc}");
    let [(cause, _)] = said(&doc, "FG8039").try_into().expect("one line");
    let fewer = "this run gets at most 2 of 4 threads, because an earlier one on 4 was stopped at \
                 its memory limit of 512.0 MiB, about the most its limits allow";
    assert_eq!(cause, fewer);
    assert_eq!(grants(&sample)[2..], [(all, 2)], "{doc}");
}

#[test]
fn a_gate_that_is_stopped_after_a_test_failed_is_red_and_asks_for_no_more() {
    if guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let wrong = "  wrong: { type: test, run: ['false'], reads: [] }\n";
    let sample = project_with(wrong, "memory=4096MiB", "900");
    // The test that takes the memory waits until fastgate knows that the other one failed.
    sample.write("held", "");
    let args = ["gate", "--all", "--json", "--set", "checks.fail-fast=false"];
    let run = piped(sample.kept_command().args(args).envs([COLD]));
    until("the failure is noted", || !notes(&sample).is_empty());
    fs::remove_file(sample.dir.path().join("held")).expect("the test goes on");
    let (doc, exit) = crate::common::document(&run.wait_with_output().expect("the gate ends"));
    assert_eq!(exit, 1, "{doc}");
    let tests = &doc["rungs"][2];
    assert_eq!(tests["status"], "failed", "{doc}");
    let failed = serde_json::json!([{"target": "api.wrong", "case": "api.wrong"}]);
    assert_eq!(tests["details"]["failed_before_stop"], failed, "{doc}");
    // The stop stands beside it, and another try could only hide the failure.
    let [(cause, _)] = said(&doc, "FG8011").try_into().expect("one stop");
    assert_eq!(
        cause,
        "the gate was stopped at its memory limit of 768.0 MiB"
    );
    assert!(said(&doc, "FG8038").is_empty(), "{doc}");
    assert_eq!(ran(&sample), (1, vec![768]), "{doc}");
    assert_eq!(notes(&sample), Vec::<PathBuf>::new());
}

/// The notes of failures in the project's log folder.
fn notes(sample: &Sample) -> Vec<PathBuf> {
    let logs = fs::read_dir(sample.home.path().join("fastgate/logs"));
    let projects = logs.into_iter().flatten().flatten();
    let notes = projects.filter_map(|project| fs::read_dir(project.path().join("open-ends")).ok());
    let notes = notes.flatten().flatten();
    let failed = notes.filter(|note| note.file_name().to_string_lossy().starts_with("failed."));
    failed.map(|note| note.path()).collect()
}
