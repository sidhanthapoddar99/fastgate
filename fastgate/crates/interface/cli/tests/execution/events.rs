mod review;
mod stopped_output;

use crate::common::{self, LIGHT_JOBS, PORTABLE_LINK, Sample, code, fixture, stdout};
use fastgate_base::test_wait::HUNG;
use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader},
    path::Path,
    process::{Child, Stdio},
    sync::mpsc,
};

/// A boundary of these paths with one check, `unit`, which passes.
fn unit(paths: &str) -> String {
    format!("paths: ['{paths}']\ncustom: {{ unit: {{ type: test, run: ['true'], reads: [] }} }}\n")
}

#[test]
fn first_failure_crosses_the_pipe_while_its_worker_and_a_sibling_are_held() {
    first_failure_crosses_the_pipe(None);
}

#[test]
fn first_failure_crosses_the_portable_link_while_its_worker_and_a_sibling_are_held() {
    first_failure_crosses_the_pipe(Some(PORTABLE_LINK));
}

fn first_failure_crosses_the_pipe(link: Option<(&str, &str)>) {
    let sample = crate::queue::sample();
    let root = sample.dir.path();
    write_held_runners(&sample);
    let (mut cmd, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    cmd.envs(link);
    let mut child = cmd
        .args(["run", "--events", "--no-fail-fast"])
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start a guarded run");
    let messages = pipe(&mut child);
    let records = until_failure(&messages);
    let emitted_first = records
        .last()
        .is_some_and(|event| event["event"] == "first_failure");
    let was_live = child.try_wait().expect("coordinator status").is_none();
    let sibling_was_held =
        root.join("peer-ready").is_file() && !root.join("peer-finished").exists();
    let own_worker_was_held = !root.join("rust-finished").exists();
    // Release the test fixture even if the live assertion fails.
    fs::write(root.join("release"), "").expect("release the workers");
    let out = child.wait_with_output().expect("settled run");
    let records: Vec<_> = records.into_iter().chain(messages).collect();
    assert!(
        was_live && sibling_was_held && own_worker_was_held && emitted_first,
        "the event must arrive before either held workload retires: {records:?}, {:?}",
        out.stderr
    );
    let terminal = verify_stream(&sample, &records);
    assert_eq!(code(&out), 1, "{terminal}");
    assert!(out.stderr.is_empty(), "{:?}", out.stderr);
    assert_eq!(
        records[1..]
            .iter()
            .filter(|event| event["event"] == "first_failure")
            .count(),
        1
    );
    let failure = records
        .iter()
        .find(|event| event["event"] == "first_failure")
        .unwrap();
    assert_eq!(failure["failure"]["target"], "api.unit", "{failure}");
    assert!(
        failure["failure"]["case"]
            .as_str()
            .unwrap()
            .contains("a_first_failure")
    );
    assert_eq!(terminal["verdict"]["state"], "red");
    assert_eq!(
        terminal["verdict"]["first_failure"]["case"],
        failure["failure"]["case"]
    );
    assert_eq!(terminal["verdict"]["targets"]["passed"], 1);
    // The red case was sure long before its target ended.
    let released = fs::metadata(root.join("release")).and_then(|file| file.modified());
    let released = fastgate_base::time::unix_ms(released.expect("its time"));
    let red = &crate::common::target(terminal, "api.unit")["proof"];
    let sure = red["first_red_ms"].as_u64();
    assert!(sure.is_some() && sure <= released, "{red} {released:?}");
    assert_eq!(red["checked"], "red");
    assert!(crate::common::target(terminal, "api.peer")["proof"]["first_red_ms"].is_null());
    assert!(root.join("peer-finished").is_file());
    assert!(root.join("rust-finished").is_file());
}

fn write_held_runners(sample: &Sample) {
    let root = sample.dir.path();
    let api = "\
language: rust
paths: ['**']
lint: false
format: false
typecheck: false
limit: 90s
test: { unit: { parallel: true } }
custom:
  peer: { type: test, run: [sh, peer.sh], reads: [] }
";
    sample.config(&[("boundaries/api.yaml", api)]);
    sample.machine("cpu=3");
    sample.write(
        "peer.sh",
        "touch peer-ready; until test -e release; do sleep .02; done; touch peer-finished\n",
    );
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'event-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
    )
    .expect("manifest");
    fixture::lock(root, "event-fixture");
    fs::create_dir(root.join("src")).expect("source directory");
    fs::write(
        root.join("src/lib.rs"),
        r#"
#[cfg(test)]
mod tests {
    fn await_marker(name: &str) {
        while !std::path::Path::new(name).is_file() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn a_first_failure() {
        await_marker("peer-ready");
        panic!("planted early failure");
    }

    #[test]
    fn b_retire_after_the_reader_releases_us() {
        await_marker("release");
        std::fs::write("rust-finished", "").unwrap();
    }
}
"#,
    )
    .expect("native Rust tests");
}

fn pipe(child: &mut Child) -> mpsc::Receiver<Value> {
    let (send, receive) = mpsc::channel();
    let stdout = child.stdout.take().expect("real stdout pipe");
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let line = line.expect("read from the pipe");
            if send
                .send(serde_json::from_str(&line).expect("one JSON event per line"))
                .is_err()
            {
                break;
            }
        }
    });
    receive
}

fn until_failure(pipe: &mpsc::Receiver<Value>) -> Vec<Value> {
    let cutoff = std::time::Instant::now() + HUNG;
    let mut records = Vec::new();
    while let Ok(event) =
        pipe.recv_timeout(cutoff.saturating_duration_since(std::time::Instant::now()))
    {
        let stop = matches!(event["event"].as_str(), Some("first_failure" | "summary"));
        records.push(event);
        if stop {
            break;
        }
    }
    records
}

fn verify_stream<'a>(sample: &Sample, events: &'a [Value]) -> &'a Value {
    let (schema, out) = sample.json(&["schema", "run-events"]);
    assert_eq!(code(&out), 0, "{schema}");
    let validator = jsonschema::validator_for(&schema["schema"]).expect("self-contained schema");
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event["seq"], index + 1, "{event}");
        if let Err(why) = validator.validate(event) {
            panic!("{why}: {event}");
        }
    }
    assert_eq!(events.first().expect("start")["event"], "start");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["event"] == "summary")
            .count(),
        1
    );
    let summary = events.last().expect("terminal event");
    assert_eq!(summary["event"], "summary");
    &summary["report"]
}

fn records(out: &std::process::Output) -> Vec<Value> {
    stdout(out)
        .lines()
        .map(|line| serde_json::from_str(line).expect("a stream event"))
        .collect()
}

#[test]
fn stripping_a_terminal_identity_keeps_one_complete_event_stream() {
    let api = unit("api/**");
    let other = |index| {
        let file = format!("boundaries/fixture-{index}.yaml");
        (file, unit(&format!("part-{index}/**")))
    };
    let others: Vec<_> = (0..128).map(other).collect();
    let others = others
        .iter()
        .map(|(file, text)| (file.as_str(), text.as_str()));
    let config: Vec<_> = others
        .chain([("boundaries/api.yaml", api.as_str())])
        .collect();
    let sample = Sample::with_config(&config);
    let out = sample.run_env(
        &["run", "api.unit", "--events"],
        &[("HC_TERMINAL_ID", "fixture-terminal"), LIGHT_JOBS],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let events = records(&out);
    let report = verify_stream(&sample, &events);
    assert_eq!(report["verdict"]["state"], "green");
    assert_eq!(
        events
            .iter()
            .filter(|event| event["event"] == "start")
            .count(),
        1
    );
}

#[test]
fn the_summary_reuses_the_single_json_verdict_and_keeps_usage_distinct() {
    let sample = Sample::of_the_examples();
    let (plain, out) = sample.json(&["run", "--no-cache", "api.unit"]);
    assert_eq!(code(&out), 0, "{plain}");
    let streamed = sample.run(&["run", "--no-cache", "api.unit", "--events"]);
    let items = records(&streamed);
    let report = verify_stream(&sample, &items);
    assert_eq!(code(&streamed), 0, "{report}");
    for field in ["command", "ok", "exit_code", "cases", "next_action"] {
        assert_eq!(report[field], plain[field], "{field}");
    }
    assert_eq!(report["verdict"]["state"], "green");
    assert_eq!(report["verdict"]["targets"], plain["verdict"]["targets"]);
    assert!(items.iter().all(|item| item["event"] != "first_failure"));

    let usage = sample.run(&["run", "--events", "--unknown-flag"]);
    assert_eq!(code(&usage), 2, "{}", stdout(&usage));
    assert_eq!(
        verify_stream(&sample, &records(&usage))["verdict"]["state"],
        "could_not_run"
    );
    let conflict = sample.run(&["run", "--events", "--json"]);
    assert_eq!(code(&conflict), 2, "{}", stdout(&conflict));
    let doc: Value = serde_json::from_slice(&conflict.stdout).expect("a single usage envelope");
    assert_eq!(doc["verdict"]["state"], "could_not_run");
}

#[test]
fn closing_stdout_after_start_does_not_change_the_verified_exit() {
    let api = "paths: ['**']\n\
               custom: { unit: { type: test, run: [sh, -c, touch ran; exit 1], reads: [] } }\n";
    let sample = Sample::with_config(&[("boundaries/api.yaml", api)]);
    let mut child = sample
        .command()
        .args(["run", "api.unit", "--events"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start");
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    stdout.read_line(&mut first).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&first).unwrap()["event"],
        "start"
    );
    drop(stdout);
    let out = child.wait_with_output().unwrap();
    assert_eq!(code(&out), 1, "{:?}", out.stderr);
    assert!(sample.dir.path().join("ran").is_file());
}

#[test]
fn why_uses_the_recorded_rule_instead_of_a_later_tree() {
    let sample = Sample::with_config(&[("boundaries/api.yaml", &unit("owned.txt"))]);
    let root = sample.dir.path();
    common::commit(root, "configure the boundary");
    fs::write(root.join("owned.txt"), "selected").unwrap();
    let (current, out) = sample.json(&["why", "api.unit", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{current}");
    assert_eq!(
        current["explanation"]["selection"]["reasons"][0]["path"],
        "owned.txt"
    );
    let (run, out) = sample.json(&["run", "--no-cache", "--changed", "HEAD"]);
    assert_eq!(code(&out), 0, "{run}");
    fs::remove_file(root.join("owned.txt")).unwrap();
    let (record, _) = sample.json(&["why", "api.unit", "--run", run["run_id"].as_str().unwrap()]);
    assert_eq!(
        record["explanation"]["selection"]["reasons"],
        current["explanation"]["selection"]["reasons"]
    );
    assert_eq!(record["explanation"]["execution"]["status"], "passed");
    assert!(record["explanation"].get("cache").is_none(), "{record}");

    let history = Path::new(run["run_dir"].as_str().unwrap()).join("why.json");
    let mut old: Value = serde_json::from_slice(&fs::read(&history).unwrap()).unwrap();
    old["targets"]["api.unit"]["cache"] =
        serde_json::json!({"decision": "hit", "why": "historical pass"});
    fs::write(history, serde_json::to_vec(&old).unwrap()).unwrap();
    let (old, out) = sample.json(&["why", "api.unit", "--run", run["run_id"].as_str().unwrap()]);
    assert_eq!(code(&out), 0, "{old}");
    assert_eq!(
        old["explanation"]["cache"]["why"], "historical pass",
        "{old}"
    );
}

#[test]
fn a_wait_is_provisional_and_the_admission_reason_survives_into_why() {
    let sample = crate::queue::sample();
    sample.config(&[("boundaries/api.yaml", &unit("**"))]);
    let mut full = crate::queue::fill(&sample);
    let mut child = sample
        .command()
        .args(["run", "--events", "api.unit"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run while the queue is full");
    let reader = pipe(&mut child);
    let start = reader.recv_timeout(HUNG);
    let waiting = reader.recv_timeout(HUNG);
    let cancelled = sample.run(&["queue", "cancel", "full"]);
    assert_eq!(code(&cancelled), 0, "{}", stdout(&cancelled));
    assert_eq!(full.ends(), Some(3));
    let out = child.wait_with_output().expect("the job settled");
    assert_eq!(code(&out), 0);
    let waiting = waiting.expect("observed the wait over stdout");
    assert_eq!(waiting["event"], "wait", "{waiting}");
    assert_eq!(waiting["next_action"]["kind"], "wait", "{waiting}");
    assert!(
        waiting["next_action"]["reason"]
            .as_str()
            .unwrap()
            .contains("needs 1 thread "),
        "{waiting}"
    );
    let events: Vec<_> = [start.expect("start"), waiting]
        .into_iter()
        .chain(reader)
        .collect();
    let terminal = verify_stream(&sample, &events);
    let (why, _) = sample.json(&[
        "why",
        "api.unit",
        "--run",
        terminal["run_id"].as_str().unwrap(),
    ]);
    assert_eq!(
        why["explanation"]["waits"][0]["last"]["reason"]["kind"], "threads",
        "{why}"
    );
}

#[test]
fn a_full_queue_reports_admission_timeout_without_executing() {
    let sample = crate::queue::sample();
    let _full = crate::queue::fill(&sample);
    // Only the admission timeout can end this wait before the case's own limit does.
    let unit = "type: test, run: [touch, started], reads: [], case-limit: 1s, limit: 1h";
    let api = format!("paths: ['**']\ncustom: {{ unit: {{ {unit} }} }}\n");
    sample.config(&[("boundaries/api.yaml", &api)]);
    let exec = [
        "queue",
        "exec",
        "--edit",
        "--json",
        "--memory",
        common::EXEC_FIXTURE_MEMORY,
        "--",
        "touch",
        "started",
    ];
    for args in [&["run", "api.unit", "--json"][..], &exec] {
        let out = sample.run_env(args, &[(common::ADMISSION_TIMEOUT, "1000")]);
        let report: Value =
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{}", stdout(&out)));
        assert_eq!(code(&out), 3, "{report}");
        assert!(
            report.to_string().contains("admission deadline expired"),
            "{report}"
        );
    }
    assert!(!sample.dir.path().join("started").exists());
}

#[test]
fn junit_failure_is_masked_and_a_missing_report_cannot_earn_green() {
    let unit = "type: test, run: [sh, report.sh], reads: [], report: junit, \
                env: { SERVICE_TOKEN: fixture-credential }";
    let api = format!("paths: ['**']\ncustom: {{ unit: {{ {unit} }} }}\n");
    let sample = Sample::with_config(&[("boundaries/api.yaml", &api)]);
    let root = sample.dir.path();
    fs::write(root.join("report.sh"), r#"#!/bin/sh
printf '<testsuite name="native"><testcase name="failed" time="0.02"><failure>%s</failure></testcase></testsuite>' "$SERVICE_TOKEN" > "$FASTGATE_JUNIT"
exit 1
"#).unwrap();
    let out = sample.run(&["run", "--events", "api.unit"]);
    let events = records(&out);
    let terminal = verify_stream(&sample, &events);
    assert_eq!(code(&out), 1, "{terminal}");
    let failure = events
        .iter()
        .find(|item| item["event"] == "first_failure")
        .expect("JUnit failure");
    assert_eq!(failure["failure"]["target"], "api.unit");
    assert_eq!(failure["next_action"]["kind"], "rerun");
    assert!(!stdout(&out).contains("fixture-credential"), "{failure}");
    fs::write(root.join("report.sh"), "exit 0\n").unwrap();
    let out = sample.run(&["run", "--events", "api.unit"]);
    let events = records(&out);
    let terminal = verify_stream(&sample, &events);
    assert_eq!(code(&out), 3, "{terminal}");
    assert_eq!(terminal["verdict"]["state"], "could_not_run");
    assert_eq!(terminal["verdict"]["targets"]["passed"], 0);
}

#[test]
fn a_verified_empty_selection_has_its_own_verdict() {
    let api = unit("**");
    let config = [
        ("boundaries/api.yaml", api.as_str()),
        (".fastignore", "note.md\n"),
    ];
    let sample = Sample::with_config(&config);
    let root = sample.dir.path();
    common::commit(root, "ignore a note");
    fs::write(root.join("note.md"), "ignored").unwrap();
    let out = sample.run(&["run", "--events", "--changed", "HEAD"]);
    let events = records(&out);
    let terminal = verify_stream(&sample, &events);
    assert_eq!(code(&out), 0, "{terminal}");
    assert_eq!(terminal["verdict"]["state"], "no_work");
    assert_eq!(terminal["verdict"]["targets"]["selected"], 0);
    let text = stdout(&sample.run(&["run", "--changed", "HEAD"]));
    assert!(
        text.contains("no work") && text.contains("every changed path was ignored"),
        "{text}"
    );
}

#[test]
fn a_mixed_failure_and_unrunnable_target_keeps_both_facts() {
    let api = "\
paths: ['**']
custom:
  broken: { type: test, run: [sh, -c, echo case-broke; exit 1], reads: [] }
  unavailable: { type: test, run: [./no-such-executable], reads: [] }
";
    let sample = Sample::with_config(&[("boundaries/api.yaml", api)]);
    sample.machine("cpu=2");
    let both = ["api.broken", "api.unavailable"];
    let args = [&["run"], &both[..], &["--events", "--no-fail-fast"]].concat();
    let out = sample.run_env(&args, &[LIGHT_JOBS]);
    let events = records(&out);
    let terminal = verify_stream(&sample, &events);
    assert_eq!(code(&out), 3, "{terminal}");
    assert_eq!(terminal["verdict"]["state"], "could_not_run");
    assert_eq!(
        terminal["verdict"]["first_failure"]["target"], "api.broken",
        "{terminal}"
    );
    assert_eq!(terminal["verdict"]["targets"]["not_run"], 1);
    assert!(
        terminal["verdict"]["reason"]
            .as_str()
            .unwrap()
            .contains("no-such-executable"),
        "{terminal}"
    );
}
