//! The first dispatch cut packs independent jobs from separate synthetic checkouts.

use super::parts::roots::split;
use crate::common::interrupt::{interrupt_until_the_end, interrupt_when_ready};
use crate::common::{SHORT_RETIREMENT, Sample, code, stdout};
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const API: &str = "\
paths: ['**']
limit: 15s
custom:
  first:
    type: test
    run: [sh, -c, 'date +%s%N > first.interval; sleep 1; date +%s%N >> first.interval']
    reads: []
  second:
    type: test
    run: [sh, -c, 'date +%s%N > second.interval; sleep 1; date +%s%N >> second.interval']
    reads: []
";

fn checkouts(n: usize) -> Vec<Sample> {
    (0..n)
        .map(|_| {
            let s = Sample::with_config(&[("boundaries/api.yaml", API)]);
            s.machine("cpu=1");
            s
        })
        .collect()
}

fn run(s: &Sample, runtime: &Path) -> Value {
    let args = ["run", "api.first", "api.second", "--json"];
    let out = s.run_env(
        &args,
        &[("FASTGATE_PRIVATE_QUEUE", runtime.to_str().unwrap())],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["cases"]["passed"], 2, "{report}");
    report
}

fn interval(s: &Sample) -> (u128, u128) {
    let text = std::fs::read_to_string(s.dir.path().join("first.interval")).unwrap();
    let mut lines = text.lines();
    (
        lines.next().unwrap().parse().unwrap(),
        lines.next().unwrap().parse().unwrap(),
    )
}

fn sample_private_scopes(s: &Sample) -> Option<u64> {
    let mut samples = s
        .queue_entries("leases")
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "run"))
        .filter_map(|entry| {
            let bytes = std::fs::read(entry.path()).ok()?;
            let doc: Value = serde_json::from_slice(&bytes).ok()?;
            let path = Path::new(doc["slice_dir"].as_str()?);
            std::fs::read_to_string(path.join("memory.current"))
                .ok()?
                .trim()
                .parse::<u64>()
                .ok()
        })
        .peekable();
    samples.peek().is_some().then(|| samples.sum())
}

fn simultaneous(samples: &[Sample], queue: &Sample) -> (Vec<Value>, Option<u64>) {
    let runtime = queue.runtime();
    std::thread::scope(|scope| {
        let jobs: Vec<_> = samples
            .iter()
            .map(|s| scope.spawn(|| run(s, &runtime)))
            .collect();
        let mut peak = None;
        while jobs.iter().any(|job| !job.is_finished()) {
            peak = peak.max(sample_private_scopes(queue));
            std::thread::sleep(Duration::from_millis(20));
        }
        (
            jobs.into_iter().map(|job| job.join().unwrap()).collect(),
            peak,
        )
    })
}

#[test]
#[ignore = "measures two and three real CLI invocations"]
fn independent_checkouts_pack_jobs_without_a_gate_wide_lease() {
    for n in [2, 3] {
        let serial = checkouts(n);
        let before = Instant::now();
        let mut serial_peak = None;
        for s in &serial {
            serial_peak = serial_peak.max(simultaneous(std::slice::from_ref(s), &serial[0]).1);
        }
        let serial_ms = before.elapsed().as_millis();
        let parallel = checkouts(n);
        let before = Instant::now();
        let (reports, parallel_peak) = simultaneous(&parallel, &parallel[0]);
        let parallel_ms = before.elapsed().as_millis();
        let intervals = parallel.iter().map(interval).collect::<Vec<_>>();
        let latest_start = intervals.iter().map(|(start, _)| *start).max().unwrap();
        let earliest_end = intervals.iter().map(|(_, end)| *end).min().unwrap();
        assert!(
            latest_start < earliest_end,
            "no common overlap among {n} jobs: {intervals:?}"
        );
        let peaks = reports
            .iter()
            .flat_map(|report| report["targets"].as_array().unwrap())
            .map(|target| target["peak_bytes"].clone())
            .collect::<Vec<_>>();
        println!(
            "{}",
            json!({
                "checkouts": n, "serial_ms": serial_ms, "parallel_ms": parallel_ms,
                "serial_scope_peak_bytes": serial_peak, "parallel_scope_peak_bytes": parallel_peak,
                "target_peaks_bytes": peaks, "overlap_ms": (earliest_end-latest_start)/1_000_000
            })
        );
    }
}

#[test]
fn independent_targets_and_parts_share_one_ready_graph() {
    targets_and_parts_share_one_ready_graph(None);
}

#[test]
fn independent_targets_and_parts_share_one_ready_graph_over_the_portable_link() {
    targets_and_parts_share_one_ready_graph(Some(crate::common::PORTABLE_LINK));
}

fn targets_and_parts_share_one_ready_graph(link: Option<(&str, &str)>) {
    let until = |own: &str, peer: &str| {
        format!(
            "printf '%s\\n' \"$FASTGATE_LEASE\" > {own}.live\n\
             until test -f {peer}.live; do sleep .02; done"
        )
    };
    let api = "paths: ['*.sh']\nlimit: 90s\n\
               custom: { whole: { type: test, run: [sh, -e, whole.sh], reads: [] } }\n";
    let part = until("part", "whole");
    let parts = [("one", part.as_str()), ("two", "true")];
    let sample = split(&parts, &[("boundaries/api.yaml", api)]);
    sample.write("whole.sh", &until("whole", "part"));
    sample.machine("cpu=2");
    let mut command = sample.kept_command();
    command.args(["run", "api.whole", "split.mix", "--json"]);
    command.envs([crate::common::LIGHT_JOBS]).envs(link);
    let (doc, exit) = crate::common::document(&command.output().expect("a run"));
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    assert_eq!(doc["targets"][0]["name"], "api.whole", "{doc}");
    assert_eq!(doc["targets"][1]["name"], "split.mix", "{doc}");
    let part = &doc["targets"][1]["parts"][0]["name"];
    assert_eq!(part, "split.mix-one", "{doc}");
    let grant = doc["run_id"].as_str().unwrap();
    for marker in ["whole.live", "part.live"] {
        let lease = std::fs::read_to_string(sample.dir.path().join(marker)).unwrap();
        assert_eq!(lease.trim(), grant);
    }
}

#[test]
fn a_started_sibling_is_reported_separately_from_untouched_targets() {
    started_sibling_is_reported_separately(None);
}

#[test]
fn a_started_sibling_is_reported_separately_over_the_portable_link() {
    started_sibling_is_reported_separately(Some(crate::common::PORTABLE_LINK));
}

fn started_sibling_is_reported_separately(link: Option<(&str, &str)>) {
    let api = "\
paths: ['**']
limit: 15s
custom:
  fail:
    type: test
    run: [sh, -c, 'until test -e peer.live; do sleep .02; done; exit 1']
    reads: []
  peer:
    type: test
    run: [sh, -c, 'touch peer.live; sleep 10; touch peer.finished']
    reads: []
  untouched: { type: test, run: [touch, untouched.ran], reads: [] }
";
    let sample = Sample::with_config(&[("boundaries/api.yaml", api)]);
    sample.machine("cpu=2");
    let root = sample.dir.path();
    let env: Vec<_> = std::iter::once(crate::common::LIGHT_JOBS)
        .chain(link)
        .collect();
    let (doc, out) = sample.json_env(&["run", "api.fail", "api.peer", "api.untouched"], &env);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    let stopped = &doc["stopped"];
    assert_eq!(stopped["target"], "api.fail", "{doc}");
    assert_eq!(stopped["stopped_targets"], json!(["api.peer"]), "{doc}");
    let untouched = &stopped["untouched_targets"];
    assert_eq!(untouched, &json!(["api.untouched"]), "{doc}");
    assert_eq!(doc["targets"][1]["state"], "fail_fast_after_exec", "{doc}");
    assert_eq!(doc["targets"][2]["state"], "fail_fast_before_exec", "{doc}");
    assert!(doc["targets"][1]["cases"].is_null());
    assert!(doc["targets"][2]["cases"].is_null());
    assert!(root.join("peer.live").exists());
    assert!(!root.join("peer.finished").exists());
    assert!(!root.join("untouched.ran").exists());
}

/// A target that runs in parts is told like a plain one when another target stops the run: `next`
/// names it, however its parts were left.
#[test]
fn a_split_target_that_another_one_cut_off_is_in_the_command_for_the_rest() {
    let fails = "until test -e a.live && test -e b.live; do sleep .02; done; exit 1";
    let api = format!(
        "paths: [api/**]\nlimit: 90s\n\
         custom: {{ fail: {{ type: test, run: [sh, -c, '{fails}'], reads: [] }} }}\n"
    );
    let works = ("b", "touch b.live; sleep 10");
    for (parts, machine, left) in [
        (
            vec![("a", "touch a.live; sleep 10"), works],
            "cpu=3",
            "every part at work",
        ),
        (
            vec![("a", "touch a.live"), works, ("c", "touch c.ran")],
            "cpu=2",
            "one passed, one at work and one never begun",
        ),
    ] {
        let sample = split(&parts, &[("boundaries/api.yaml", &api)]);
        sample.machine(machine);
        let mut command = sample.kept_command();
        command.args(["run", "api.fail", "split.mix", "--json"]);
        command.envs([crate::common::LIGHT_JOBS]);
        let (doc, exit) = crate::common::document(&command.output().expect("a run"));
        assert_eq!(exit, 1, "{left}: {doc:#}");
        let stopped = &doc["stopped"];
        assert_eq!(stopped["target"], "api.fail", "{left}: {doc:#}");
        assert_eq!(stopped["stopped_targets"], json!(["split.mix"]), "{left}");
        assert_eq!(stopped["untouched_targets"], json!([]), "{left}");
        let rest = "fastgate run --no-fail-fast split.mix";
        assert_eq!(doc["next"][0], rest, "{left}");
        assert!(!sample.dir.path().join("c.ran").exists());
    }
}

/// The target that could not run is the one to mend, so it stays the first to be named.
#[test]
fn a_target_stopped_for_another_one_says_so() {
    let peer = |paths: &str| {
        let peer = "type: test, run: [sh, -c, sleep 10], reads: []";
        format!("paths: [{paths}]\ncustom: {{ peer: {{ {peer} }} }}\n")
    };
    let web = "language: typescript\npaths: [web/**]\nlint: false\nformat: false\n\
               typecheck: false\ntest: { unit: {} }\n";
    let sample = Sample::with_config(&[
        ("boundaries/a.yaml", &peer("a/**")),
        ("boundaries/web.yaml", web),
        ("boundaries/z.yaml", &peer("z/**")),
    ]);
    sample.machine("cpu=2");
    let package = r#"{ "devDependencies": { "vitest": "3.0.0" } }"#;
    sample.write("package.json", package);
    sample.write("web/a.test.ts", "");
    let light = [crate::common::LIGHT_JOBS];
    let (doc, out) = sample.json_env(&["run", "--only", "tests"], &light);
    assert_eq!(code(&out), 3, "{doc:#}");
    let causes: Vec<_> = doc["diagnostics"].as_array().unwrap().iter().collect();
    let causes: Vec<_> = causes
        .iter()
        .map(|said| said["cause"].as_str().unwrap())
        .collect();
    assert!(causes[0].contains("vitest is not installed"), "{causes:#?}");
    for cause in &causes[1..] {
        assert!(
            cause.ends_with("because another target could not run"),
            "{causes:#?}"
        );
    }
    assert_eq!(doc["next_action"]["command"], "npm install", "{doc:#}");
    let text = stdout(&sample.run_env(&["run", "--only", "tests"], &light));
    assert!(text.contains("\nnot run: a.peer, z.peer"), "{text}");
}

#[test]
fn an_interrupt_preserves_the_passed_target_and_the_started_cancellation() {
    interrupt_after_pass("touch held; sleep 600", interrupt_when_ready);
}

#[test]
fn a_second_ctrl_c_keeps_the_settled_results() {
    // Install the disposition before publishing readiness. The run ends before this worker's polite
    // stop can finish.
    let doc = interrupt_after_pass(IGNORE_TERM, interrupt_until_the_end);
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG6027"),
        "{doc}"
    );
}

const IGNORE_TERM: &str = "trap '' TERM; : > held; exec sleep 600";

#[test]
fn an_interrupt_keeps_a_completed_part_when_another_target_ignores_term() {
    // The build of the parts leaves the thread free, and `hold` would take it.
    let api = waiting("", IGNORE_TERM)
        .replacen("limit: 600s", "limit: 600s, after: [split.mix]", 1)
        .replacen(
            "later.ran], reads: []",
            "later.ran], reads: [], after: [split.mix]",
            1,
        );
    let parts = [("a", "true"), ("b", "true")];
    let sample = split(&parts, &[("boundaries/api.yaml", &api)]);
    let doc = interrupted(&sample, ("split.mix", 2), |command, ready| {
        interrupt_when_ready(command.envs([SHORT_RETIREMENT]), ready)
    });
    let part = &doc["targets"][0]["parts"][0];
    assert_eq!(part["name"], "split.mix-a", "{doc}");
    assert_eq!(part["status"], "passed", "{doc}");
}

/// The boundary `api` with the check `hold`, which runs this script, the check `later`, and `more`.
fn waiting(more: &str, hold: &str) -> String {
    format!(
        "\
paths: [api/**]
custom:
{more}  hold: {{ type: test, run: [sh, -c, {hold:?}], reads: [], limit: 600s }}
  later: {{ type: test, run: [touch, later.ran], reads: [] }}
"
    )
}

fn interrupt_after_pass(
    hold: &str,
    interrupt: impl FnOnce(&mut Command, &Path) -> Output,
) -> Value {
    let passed = "  passed: { type: test, run: ['true'], reads: [] }\n";
    let api = waiting(passed, hold);
    let sample = Sample::with_config(&[("boundaries/api.yaml", &api)]);
    interrupted(&sample, ("api.passed", 1), interrupt)
}

/// Runs a check with this name and number of tests, and interrupts the run in `api.hold` after it.
fn interrupted(
    sample: &Sample,
    (passes, tests): (&str, u64),
    interrupt: impl FnOnce(&mut Command, &Path) -> Output,
) -> Value {
    sample.machine("cpu=1");
    let root = sample.dir.path();
    let out = interrupt(
        sample
            .kept_command()
            // The second leaf can start only after the first capture retired.
            .env("FG_TEST_COLD_MEMORY_MIB", "512")
            .args(["run", passes, "api.hold", "api.later", "--json"]),
        &root.join("held"),
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 130, "{doc}");
    assert_eq!(doc["exit_code"], 130, "{doc}");
    assert_eq!(doc["targets"][0]["name"], passes, "{doc}");
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
    assert_eq!(doc["targets"][1]["name"], "api.hold", "{doc}");
    assert_eq!(doc["targets"][1]["state"], "stopped", "{doc}");
    assert!(doc["targets"][1]["cases"].is_null());
    assert_eq!(doc["targets"][2]["name"], "api.later", "{doc}");
    assert_eq!(doc["targets"][2]["state"], "not_started", "{doc}");
    assert!(!root.join("later.ran").exists());
    assert_eq!(doc["cases"]["passed"], tests, "{doc}");
    doc
}

/// A leaf whose capture could not show its tree retired is reported as a capture fault, and the run
/// stops before any other leaf starts, so no leaf runs on the width the unproved tree may still use.
#[test]
fn an_unretired_leaf_stops_the_run_before_the_next_leaf_starts() {
    let api = "\
paths: ['**']
limit: 15s
custom:
  unproved: { type: test, run: [touch, unproved.ran], reads: [] }
  later: { type: test, run: [touch, later.ran], reads: [] }
";
    let sample = Sample::with_config(&[("boundaries/api.yaml", api)]);
    sample.machine("cpu=1");
    let root = sample.dir.path();
    let env = [
        crate::common::LIGHT_JOBS,
        ("FG_TEST_UNPROVED_RETIREMENT", r#""target":"api.unproved""#),
    ];
    let args = ["run", "--no-fail-fast", "api.unproved", "api.later"];
    let (doc, out) = sample.json_env(&args, &env);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(root.join("unproved.ran").exists(), "the unproved leaf ran");
    assert!(
        !root.join("later.ran").exists(),
        "the next leaf started: {doc}"
    );
    assert_eq!(doc["targets"][0]["name"], "api.unproved", "{doc}");
    assert_eq!(doc["targets"][0]["state"], "unjudged", "{doc}");
    assert_eq!(doc["targets"][1]["name"], "api.later", "{doc}");
    assert_eq!(doc["targets"][1]["state"], "not_started", "{doc}");
    assert!(
        doc["verdict"]["reason"]
            .as_str()
            .is_some_and(|why| why.contains("process retirement could not be confirmed")),
        "{doc}"
    );
}

/// A worker is told the stamp of every folder its target reads. With this many folders that is
/// more than one argument of a process can hold.
#[test]
fn a_target_that_reads_many_folders_starts_its_worker_and_keeps_its_pass() {
    const FOLDERS: usize = 1500;
    let data = "\
paths: ['data/**']
custom:
  first: { type: test, run: ['true'], reads: ['data/**'] }
  second: { type: test, run: ['true'], reads: ['data/**'] }
";
    let s = Sample::with_config(&[("boundaries/data.yaml", data)]);
    let root = s.dir.path();
    for n in 0..FOLDERS {
        crate::common::write(root, &format!("data/a_folder_of_the_project_{n}/file"), "");
    }
    crate::common::commit(root, "many folders");
    let names = ["data.first", "data.second"];
    let args = ["run", "data.first", "data.second", "--json"];
    let (doc, exit) = crate::common::document(&s.run(&args));
    assert_eq!(exit, 0, "{doc}");
    let (doc, exit) = crate::common::document(&s.run(&args));
    assert_eq!(exit, 0, "{doc}");
    crate::common::assert_reused(&doc, &names);
}
