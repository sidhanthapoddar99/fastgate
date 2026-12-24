//! The first dispatch cut packs independent jobs from separate synthetic checkouts.

use crate::common::interrupt::{interrupt_until_the_end, interrupt_when_ready};
use crate::common::{SHORT_RETIREMENT, Sample, code, stdout};
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};
use std::time::{Duration, Instant};

const CONFIG: &str = r#"
[machine]
cpu = "1"

[target.first]
runner = "command"
timeout = "15s"
command = ["sh", "-c", 'date +%s%N > first.interval; sleep 1; date +%s%N >> first.interval']

[target.second]
runner = "command"
timeout = "15s"
command = ["sh", "-c", 'date +%s%N > second.interval; sleep 1; date +%s%N >> second.interval']
"#;

fn checkouts(n: usize) -> Vec<Sample> {
    (0..n)
        .map(|_| {
            let s = Sample::new();
            crate::common::write_project(s.dir.path().join("fastgate.toml"), CONFIG).unwrap();
            s
        })
        .collect()
}

fn run(s: &Sample, runtime: &Path) -> Value {
    let args = ["run", "first", "second", "--json"];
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
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"
[machine]
cpu = "2"

[target.whole]
runner = "command"
timeout = "15s"
command = ["sh", "-ec", '''
printf '%s\n' "$FASTGATE_LEASE" > whole.live
until test -f part.live; do sleep .02; done
''']

[target.bundle]
runner = "parts"
parts = ["one"]

[target.one]
runner = "command"
selection = "opt-in"
timeout = "15s"
command = ["sh", "-ec", '''
printf '%s\n' "$FASTGATE_LEASE" > part.live
until test -f whole.live; do sleep .02; done
''']
"#,
    )
    .unwrap();
    let env: Vec<_> = std::iter::once(crate::common::LIGHT_JOBS)
        .chain(link)
        .collect();
    let (doc, out) = sample.json_env(&["run", "whole", "bundle"], &env);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_eq!(doc["targets"][0]["name"], "whole", "{doc}");
    assert_eq!(doc["targets"][1]["name"], "bundle", "{doc}");
    assert_eq!(doc["targets"][1]["parts"][0]["name"], "one", "{doc}");
    let grant = doc["run_id"].as_str().unwrap();
    for marker in ["whole.live", "part.live"] {
        assert_eq!(
            std::fs::read_to_string(root.join(marker)).unwrap().trim(),
            grant
        );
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
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"
[machine]
cpu = "2"

[target.fail]
runner = "command"
timeout = "15s"
command = ["sh", "-c", 'until test -e peer.live; do sleep .02; done; exit 1']

[target.peer]
runner = "command"
timeout = "15s"
command = ["sh", "-c", 'touch peer.live; sleep 10; touch peer.finished']

[target.untouched]
runner = "command"
timeout = "15s"
command = ["touch", "untouched.ran"]
"#,
    )
    .unwrap();
    let env: Vec<_> = std::iter::once(crate::common::LIGHT_JOBS)
        .chain(link)
        .collect();
    let (doc, out) = sample.json_env(&["run", "fail", "peer", "untouched"], &env);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    assert_eq!(doc["stopped"]["target"], "fail", "{doc}");
    assert_eq!(doc["stopped"]["stopped_targets"], json!(["peer"]), "{doc}");
    assert_eq!(
        doc["stopped"]["untouched_targets"],
        json!(["untouched"]),
        "{doc}"
    );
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
    let part = |command: &str| {
        format!(
            "selection = 'opt-in'\nrunner = 'command'\ntimeout = '15s'\n\
             command = ['sh', '-c', '{command}']\n"
        )
    };
    let works = part("touch works.live; sleep 10");
    for (parts, left) in [
        (vec![("works", works.clone())], "every part at work"),
        (
            vec![
                ("done", part("true")),
                ("works", works),
                ("waits", part("touch waits.ran")),
            ],
            "one passed, one at work and one never begun",
        ),
    ] {
        let sample = Sample::new();
        let names: Vec<_> = parts.iter().map(|(name, _)| *name).collect();
        let mut config = format!(
            "[machine]\ncpu = '2'\n[target.fail]\nrunner = 'command'\ntimeout = '15s'\n\
             command = ['sh', '-c', 'until test -e works.live; do sleep .02; done; exit 1']\n\
             [target.mix]\nrunner = 'parts'\nparts = {names:?}\n"
        );
        for (name, text) in &parts {
            config.push_str(&format!("[target.{name}]\n{text}"));
        }
        crate::common::write_project(sample.dir.path().join("fastgate.toml"), config).unwrap();
        let light = [crate::common::LIGHT_JOBS];
        let (doc, out) = sample.json_env(&["run", "fail", "mix"], &light);
        assert_eq!(code(&out), 1, "{left}: {doc:#}");
        let stopped = &doc["stopped"];
        assert_eq!(stopped["target"], "fail", "{left}: {doc:#}");
        assert_eq!(stopped["stopped_targets"], json!(["mix"]), "{left}");
        assert_eq!(stopped["untouched_targets"], json!([]), "{left}");
        assert_eq!(doc["next"][0], "fastgate run --no-fail-fast mix", "{left}");
        assert!(!sample.dir.path().join("waits.ran").exists());
    }
}

/// The target that could not run is the one to mend, so it stays the first to be named.
#[test]
fn a_target_stopped_for_another_one_says_so() {
    let sample = Sample::new();
    let root = sample.dir.path();
    let peer = r#"runner = "command"
command = ["sh", "-c", "sleep 10"]"#;
    let config = format!(
        "[machine]\ncpu = '2'\n[target.a-peer]\n{peer}\n[target.web]\nrunner = 'vitest'\n\
         [target.z-peer]\n{peer}\n"
    );
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    let light = [crate::common::LIGHT_JOBS];
    let (doc, out) = sample.json_env(&["run"], &light);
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
    let text = stdout(&sample.run_env(&["run"], &light));
    assert!(text.contains("\nnot run: a-peer, z-peer"), "{text}");
}

#[test]
fn an_interrupt_preserves_the_passed_target_and_the_started_cancellation() {
    interrupt_after_pass("", "touch held; sleep 600", interrupt_when_ready);
}

#[test]
fn a_second_ctrl_c_keeps_the_settled_results() {
    // Install the disposition before publishing readiness. The run ends before this worker's polite
    // stop can finish.
    let doc = interrupt_after_pass("", IGNORE_TERM, interrupt_until_the_end);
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
    let doc = interrupt_after_pass(
        r#"
runner = "parts"
parts = ["unit"]

[target.unit]
selection = "opt-in"
"#,
        IGNORE_TERM,
        |command, ready| interrupt_when_ready(command.envs([SHORT_RETIREMENT]), ready),
    );
    assert_eq!(doc["targets"][0]["parts"][0]["name"], "unit", "{doc}");
    assert_eq!(doc["targets"][0]["parts"][0]["status"], "passed", "{doc}");
}

fn interrupt_after_pass(
    part: &str,
    hold: &str,
    interrupt: impl FnOnce(&mut Command, &Path) -> Output,
) -> Value {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        format!(
            r#"
[machine]
cpu = "1"

[target.passed]
{part}
runner = "command"
command = ["true"]

[target.hold]
runner = "command"
timeout = "600s"
command = ["sh", "-c", "{hold}"]

[target.later]
runner = "command"
command = ["touch", "later.ran"]
"#
        ),
    )
    .unwrap();
    let out = interrupt(
        sample
            .command()
            // The second leaf can start only after the first capture retired.
            .env("FG_TEST_COLD_MEMORY_MIB", "512")
            .args(["run", "passed", "hold", "later", "--json"]),
        &root.join("held"),
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 130, "{doc}");
    assert_eq!(doc["exit_code"], 130, "{doc}");
    assert_eq!(doc["targets"][0]["name"], "passed", "{doc}");
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
    assert_eq!(doc["targets"][1]["name"], "hold", "{doc}");
    assert_eq!(doc["targets"][1]["state"], "stopped", "{doc}");
    assert!(doc["targets"][1]["cases"].is_null());
    assert_eq!(doc["targets"][2]["name"], "later", "{doc}");
    assert_eq!(doc["targets"][2]["state"], "not_started", "{doc}");
    assert!(!root.join("later.ran").exists());
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    doc
}

/// A leaf whose capture could not show its tree retired is reported as a capture fault, and the run
/// stops before any other leaf starts, so no leaf runs on the width the unproved tree may still use.
#[test]
fn an_unretired_leaf_stops_the_run_before_the_next_leaf_starts() {
    let sample = Sample::new();
    let root = sample.dir.path();
    crate::common::write_project(
        root.join("fastgate.toml"),
        r#"
[machine]
cpu = "1"

[target.unproved]
runner = "command"
timeout = "15s"
command = ["touch", "unproved.ran"]

[target.later]
runner = "command"
timeout = "15s"
command = ["touch", "later.ran"]
"#,
    )
    .unwrap();
    let env = [
        crate::common::LIGHT_JOBS,
        ("FG_TEST_UNPROVED_RETIREMENT", r#""target":"unproved""#),
    ];
    let (doc, out) = sample.json_env(&["run", "--no-fail-fast", "unproved", "later"], &env);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(root.join("unproved.ran").exists(), "the unproved leaf ran");
    assert!(
        !root.join("later.ran").exists(),
        "the next leaf started: {doc}"
    );
    assert_eq!(doc["targets"][0]["name"], "unproved", "{doc}");
    assert_eq!(doc["targets"][0]["state"], "unjudged", "{doc}");
    assert_eq!(doc["targets"][1]["name"], "later", "{doc}");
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
    let s = Sample::new();
    let root = s.dir.path();
    let mut config = String::from("[boundary.data]\npaths = ['data/**']\n");
    for name in ["first", "second"] {
        config.push_str(&format!(
            "[target.{name}]\nboundary = 'data'\nrunner = 'command'\ncommand = ['true']\n\
             cache-inputs = 'declared'\nreads = ['data/**']\n"
        ));
    }
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    for n in 0..FOLDERS {
        crate::common::write(root, &format!("data/a_folder_of_the_project_{n}/file"), "");
    }
    crate::common::commit(root, "many folders");
    let names = ["first", "second"];
    let args = ["run", "first", "second", "--json"];
    let (doc, exit) = crate::common::document(&s.run(&args));
    assert_eq!(exit, 0, "{doc}");
    let (doc, exit) = crate::common::document(&s.run(&args));
    assert_eq!(exit, 0, "{doc}");
    crate::common::assert_reused(&doc, &names);
}
