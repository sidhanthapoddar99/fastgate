mod busy;

use super::*;
use crate::runview::model::{Model, Planned};
use serde_json::json;
use std::time::Duration;

fn printed() -> Printed {
    Printed::new(
        0,
        "the verbose text".into(),
        "warning: a note the log keeps\n".into(),
    )
}

fn failure(case: &str, cause: &[&str]) -> Value {
    json!({
        "target": "portal-access",
        "case": case,
        "status": "failed",
        "why": "failed",
        "duration_ms": 12.0,
        "location": "src/grants.rs:88",
        "cause": cause,
        "cause_cut": false,
        "same_cause": [],
        "same_cause_count": 0,
        "rerun": format!("fastgate run portal-access --case '{case}'"),
        "log": "/runs/r/portal-access.log",
    })
}

fn doc(state: &str, failures: Vec<Value>) -> Value {
    let failed = failures.len();
    let first = failures.first().cloned().unwrap_or(Value::Null);
    json!({
        "verdict": {
            "state": state,
            "reason": "",
            "targets": {"selected": 14, "passed": 12, "failed": usize::from(failed > 0) * 2, "not_run": 0, "no_tests": 0},
            "elapsed_ms": 102_400,
            "first_failure": first,
        },
        "next_action": if failed > 0 { json!({"kind": "fix", "location": "src/grants.rs:88"}) } else { Value::Null },
        "cases": {"selected": 1203, "passed": 1203 - failed, "failed": failed},
        "failures": failures,
        "targets": [{"name": "portal-access"}],
        "effective_width": 3.5,
        "threads_used": 3.8,
        "threads_allowed": 9.5,
        "threads_maximum": 32,
        "widths": {"left_out": 0, "entries": [
            {"kind": "started", "at_ms": 0, "threads": 4, "memory_bytes": 1, "queue_saw": null},
            {"kind": "changed", "at_ms": 30_000, "threads": 12, "memory_bytes": 1, "queue_saw": null},
        ]},
        "waiting_share": 0.35,
        "width": 16,
    })
}

#[test]
fn the_start_and_verdict_show_the_same_limits_after_the_estimate_and_width() {
    use fastgate_queue::machine::{By, Limit};
    let now = Instant::now();
    let snap = Model::new(now, Vec::new()).snapshot(now);
    let doc = doc("green", Vec::new());
    let plain = RunLimits::default();
    let start = start_line("run", &snap, plain);
    let end = verdict_line(&doc, plain);
    assert!(!start.contains("cores"));
    assert!(end.ends_with("threads 4 to 12 of 32, 40% used · idle 35% of the time"));
    let limited = RunLimits {
        cores: Some(Limit {
            threads: 4,
            of: 32,
            by: By::Affinity,
        }),
        serial: Some("one test at a time in each check (--set checks.parallel=false)"),
    };
    let notes = " · may use only 4 of 32 cores (CPU affinity of the command that started it, \
                 as taskset sets it) · one test at a time in each check (--set checks.parallel=false)";
    assert_eq!(start_line("run", &snap, limited), format!("{start}{notes}"));
    assert_eq!(verdict_line(&doc, limited), format!("{end}{notes}"));
}

#[test]
fn a_green_run_prints_three_lines_with_the_start() {
    let mut out = printed();
    end(
        &mut out,
        &doc("green", Vec::new()),
        30,
        Some("/tmp/fastgate/r/run.log"),
        RunLimits::default(),
    );
    assert_eq!(
        out.stdout,
        "fastgate run: green · 14 checks · 1,203 cases · 1m42s · threads 4 to 12 of 32, 40% used · idle 35% of the time\n\
         log: /tmp/fastgate/r/run.log\n"
    );
    assert!(out.stderr.is_empty(), "the log keeps the diagnostics");
}

#[test]
fn a_red_run_shows_each_failure_in_at_most_six_lines_under_the_cap() {
    let cause = [
        "left 3, right 4",
        "a second line",
        "a third line",
        "a fourth line",
    ];
    let many: Vec<Value> = (0..40)
        .map(|i| failure(&format!("grants::case_{i}"), &cause))
        .collect();
    let mut out = printed();
    end(
        &mut out,
        &doc("red", many),
        30,
        Some("/tmp/r/run.log"),
        RunLimits::default(),
    );
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert!(
        lines.len() < 30,
        "{} lines with the start line",
        lines.len() + 1
    );
    assert_eq!(
        lines[0],
        "fastgate run: red · 2 of 14 checks failed · 1,203 cases, 40 failed · 1m42s · threads 4 to 12 of 32, 40% used · idle 35% of the time"
    );
    assert_eq!(
        lines[1],
        "✗ portal-access grants::case_0 src/grants.rs:88 left 3, right 4"
    );
    assert_eq!(
        lines[4],
        "  rerun: fastgate run portal-access --case 'grants::case_0'"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("… ") && l.ends_with("more failure(s) in the log"))
    );
    assert_eq!(lines[lines.len() - 2], "next: fix src/grants.rs:88");
    assert_eq!(lines[lines.len() - 1], "log: /tmp/r/run.log");
    let block = failure_block(&serde_json::from_value(failure("x", &cause)).unwrap());
    assert!(block.len() <= 6);
}

#[test]
fn an_unmeasured_run_says_its_use_is_unknown_never_zero() {
    let mut unmeasured = doc("green", Vec::new());
    unmeasured["effective_width"] = Value::Null;
    unmeasured["threads_used"] = Value::Null;
    unmeasured["waiting_share"] = Value::Null;
    let mut out = printed();
    end(&mut out, &unmeasured, 30, None, RunLimits::default());
    assert_eq!(
        out.stdout,
        "fastgate run: green · 14 checks · 1,203 cases · 1m42s · threads 4 to 12 of 32, used unknown\n"
    );
    assert_eq!(
        busy_text(&json!({"effective_width": 0.0, "waiting_share": 1.0})),
        "width 0.0 · idle 100% of the time",
        "a measured idle target is 0, shown as measured"
    );
}

#[test]
fn headless_prints_nothing_unless_no_log_kept_the_result() {
    let mut out = printed();
    silent(&mut out, Some("/tmp/r/run.log"));
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    let mut out = printed();
    silent(&mut out, None);
    assert!(out.stdout.is_empty());
    assert!(
        !out.stderr.is_empty(),
        "with no log, stderr is the only record"
    );
}

#[test]
fn the_start_line_and_heartbeat_say_unknown_rather_than_guess() {
    let origin = std::time::Instant::now();
    let plan = |median: Option<u64>, cases| Planned {
        name: "t".into(),
        filter: None,
        median: median.map(Duration::from_secs),
        cases,
        needs: Vec::new(),
    };
    let known = Model::new(
        origin,
        vec![plan(Some(100), Some(1203)), plan(Some(40), Some(1))],
    );
    assert_eq!(
        start_line("run", &known.snapshot(origin), RunLimits::default()),
        "fastgate run: 2 checks · about 1,204 cases · about 1m40s"
    );
    let unknown = Model::new(origin, vec![plan(None, None)]);
    assert_eq!(
        start_line("run", &unknown.snapshot(origin), RunLimits::default()),
        "fastgate run: 1 check · cases unknown · time unknown"
    );
    assert_eq!(
        heartbeat(&unknown.snapshot(origin + Duration::from_secs(60))),
        "… 1m00s · 0 of 1 check done · 0 cases · unknown left"
    );
}

/// What of a gate is no test has a name and a time, and leaves the numbers of the tests alone.
#[test]
fn a_gate_names_the_units_that_run_beside_the_numbers_of_its_tests() {
    let origin = std::time::Instant::now();
    let at = |s| origin + Duration::from_secs(s);
    let test = Planned {
        name: "clippy".into(),
        filter: None,
        median: Some(Duration::from_secs(40)),
        cases: Some(9),
        needs: Vec::new(),
    };
    let units = |tests: Vec<Planned>| {
        let mut model = Model::new(origin, tests);
        assert!(model.unit("lint", "clippy") && model.unit("lint", "ruff"));
        assert!(!model.unit("lint", "ruff"), "it is known");
        model.start("clippy", at(2));
        model
    };
    let mut model = units(vec![test]);
    let start = start_line("gate", &model.snapshot(at(2)), RunLimits::default());
    assert_eq!(
        start,
        "fastgate gate: 1 check with tests · about 9 cases · time unknown"
    );
    assert_eq!(
        heartbeat(&model.snapshot(at(60))),
        "… 1m00s · 0 of 1 check done · 0 cases of about 9 · unknown left · \
         lint clippy runs for 58s"
    );
    // The target of the same name starts once its rung has ended.
    for unit in ["clippy", "ruff"] {
        model.end(unit, State::Passed, at(61));
    }
    model.start("clippy", at(70));
    assert_eq!(
        heartbeat(&model.snapshot(at(80))),
        "… 1m20s · 0 of 1 check done · 0 cases of about 9 · 30s left"
    );

    let alone = units(Vec::new());
    let start = start_line("gate", &alone.snapshot(at(2)), RunLimits::default());
    assert_eq!(start, "fastgate gate: no tests · time unknown");
    let line = heartbeat(&alone.snapshot(at(60)));
    assert_eq!(line, "… 1m00s · lint clippy runs for 58s");
}

#[test]
fn a_build_wait_is_not_time_spent_testing() {
    let origin = Instant::now();
    let at = |s| origin + Duration::from_secs(s);
    let plan = Planned {
        name: "app".into(),
        filter: None,
        median: Some(Duration::from_secs(13)),
        cases: Some(2),
        needs: Vec::new(),
    };
    let mut model = Model::new(origin, vec![plan]);
    model.start("app", origin);
    model.build("app", true, origin);
    let waiting = heartbeat(&model.snapshot(at(88)));
    assert!(waiting.contains("app waits for the build"), "{waiting}");
    assert!(!waiting.contains("usually"), "{waiting}");
    model.build("app", false, at(129));
    assert!(model.late(at(130)).is_empty());
    let testing = heartbeat(&model.snapshot(at(156)));
    assert!(
        testing.contains("app has run 27s, usually 13s"),
        "{testing}"
    );
}

/// While a start waits for room, each line of the progress says what the machine lacks, and the
/// queue's readers see it at the target.
#[test]
fn the_progress_says_what_a_start_waits_for_until_the_wait_is_over() {
    let origin = std::time::Instant::now();
    let plan = |name: &str| Planned {
        name: name.into(),
        filter: None,
        median: None,
        cases: None,
        needs: Vec::new(),
    };
    let mut model = Model::new(origin, ["a", "b", "c"].map(plan).into());
    let line = |model: &Model| heartbeat(&model.snapshot(origin));
    let quiet = "… 0ms · 0 of 3 checks done · 0 cases · unknown left";
    let said = format!("{quiet} · b waits for room to start a command: memory is low");
    // Two commands of one target wait, then one.
    assert!(model.waits("b", "memory is low") && model.waits("b", "memory is low"));
    assert_eq!(line(&model), said);
    assert!(model.waited("b"));
    assert_eq!(line(&model), said);
    let shown = model.shown((origin, 0)).targets;
    let waits: Vec<_> = shown.iter().map(|t| t.waits.as_deref()).collect();
    assert_eq!(waits, [None, Some("memory is low"), None]);
    model.waits("c", "memory is low");
    assert_eq!(line(&model), format!("{said}, and so does 1 more check"));
    // A target that ended waits for nothing, whatever its worker still had to say.
    model.end("c", fastgate_base::progress::State::NotRun, origin);
    assert!(model.waited("b") && !model.waited("b"));
    assert_eq!(line(&model), quiet.replace("0 of 3", "1 of 3"));
}

#[test]
fn the_progress_names_what_has_run_longest_far_over_its_usual_time() {
    let origin = std::time::Instant::now();
    let plan = |name: &str| Planned {
        name: name.into(),
        filter: None,
        median: Some(Duration::from_secs(5)),
        cases: None,
        needs: Vec::new(),
    };
    let mut model = Model::new(origin, ["a", "b"].map(plan).into());
    let at = |s| origin + Duration::from_secs(s);
    model.start("a", at(5));
    model.start("b", at(0));
    assert_eq!(
        heartbeat(&model.snapshot(at(30))),
        "… 30s · 0 of 2 checks done · 0 cases · unknown left · b has run 30s, usually 5.0s; \
         1 more far over their usual time"
    );
}

#[test]
fn skipped_cases_are_named_beside_the_count() {
    let mut doc = doc("green", Vec::new());
    assert!(!result(&doc, 30, Says::default()).contains("skipped"));
    doc["cases"]["skipped"] = json!(2);
    let text = result(&doc, 30, Says::default());
    assert!(text.contains(" · 1,203 cases · 2 skipped · "), "{text}");
}

#[test]
fn targets_that_did_not_run_are_named_with_the_command_that_runs_them() {
    let mut doc = doc("red", vec![failure("a", &["no"])]);
    doc["targets"] = json!([
        {"name": "portal-access", "status": "failed"},
        {"name": "peer", "status": "not_run", "state": "fail_fast_after_exec"},
        {"name": "own", "status": "not_run"},
        {"name": "split", "status": "not_run"},
    ]);
    doc["stopped"] = json!({
        "untouched_targets": ["e", "d", "c", "b", "a"],
        "stopped_targets": ["peer", "split"],
        "rerun": "fastgate run --no-fail-fast a b",
    });
    let text = result(&doc, 30, Says::default());
    let want = "\nnot run: a, b, c, d, e and 2 more · fastgate run --no-fail-fast a b\n";
    assert!(text.contains(want), "{text}");
}

#[test]
fn the_runs_own_place_is_never_past_the_last_one() {
    let wait = fastgate_status::wait::QueueWait {
        service_bytes: 0,
        place: 2,
        waiting: 1,
        threads: 1,
        memory: 1,
        why: String::new(),
        holders: Vec::new(),
        start_ms: None,
    };
    assert_eq!(place(&wait), "2nd of 2");
}

#[test]
fn observed_file_lock_names_verified_processes_and_never_guesses_a_duration() {
    let mut target = json!({"file_lock": {
        "device_inode": "08:03:144", "waiter_pid": 93, "holder_pid": 99, "holder_target": "api"
    }});
    assert_eq!(
        busy_text(&target),
        "width unknown · file lock 08:03:144 (waiter PID 93, holder PID 99, check api)"
    );
    target["file_lock"]["holder_target"] = Value::Null;
    assert_eq!(
        busy_text(&target),
        "width unknown · file lock 08:03:144 (waiter PID 93, holder PID 99, check unknown)"
    );
}

#[test]
fn a_headline_folds_a_long_value_and_the_block_keeps_it_whole() {
    let printed = r#"assertion `left != right` failed: Output { status: ExitStatus(0), stdout: "{\n  \"ok\": true\n}\n" }"#;
    let long: Failure = serde_json::from_value(failure(
        "x",
        &[printed, "  left: Some(0)", " right: Some(0)"],
    ))
    .unwrap();
    assert_eq!(headline(&long), "x src/grants.rs:88 assertion: Output {…}");
    let block = failure_block(&long);
    assert_eq!(
        block[1],
        format!("  {}", single_line(printed)),
        "the value the headline folded"
    );
    assert_eq!(
        block[2..4],
        ["  left: Some(0)", "  right: Some(0)"],
        "both sides after it"
    );
    let short = [
        "assertion `left == right` failed: create returns 201",
        "  left: 409",
        " right: 201",
    ];
    let short: Failure = serde_json::from_value(failure("y", &short)).unwrap();
    assert_eq!(
        headline(&short),
        "y src/grants.rs:88 assertion: create returns 201"
    );
    assert_eq!(failure_block(&short)[1..3], ["  left: 409", "  right: 201"]);
}

/// An agent reads them before the verdict, and they take no room from the failures.
#[test]
fn the_open_warnings_stand_before_the_verdict() {
    let mut doc = doc("red", vec![failure("a", &["no"])]);
    let bare = {
        let mut printed = printed();
        end(&mut printed, &doc, 9, Some("/log"), RunLimits::default());
        printed.stdout
    };
    doc["warnings"] = json!([{
        "id": "a1b2c3d4", "code": "FG2044", "level": "warning", "subject": "tools",
        "cost": {"files": 3}, "ignored_at": null, "cause": "No boundary has it.",
        "next": "fastgate explain FG2044",
    }]);
    doc["warnings_ignored"] = json!(2);
    let mut printed = printed();
    end(&mut printed, &doc, 9, Some("/log"), RunLimits::default());
    let block = printed
        .stdout
        .strip_suffix(&bare)
        .expect("the rest is the same");
    let lines: Vec<&str> = block.lines().collect();
    assert_eq!(lines[0], "warning FG2044  a1b2c3d4  tools: 3 files");
    assert_eq!(lines.len(), 4, "{block}");
    assert!(!printed.stdout.contains("2 ignored"), "{block}");
}

/// A build that finds no space left is easier to understand beside the disk that was low.
#[test]
fn the_end_says_that_a_disk_was_low() {
    let doc = json!({
        "verdict": {"state": "red"},
        "targets": [],
        "diagnostics": [
            {"code": "FG2049", "severity": "warning", "cause": "of no interest here"},
            {"code": "FG8036", "severity": "warning", "cause": "/ has 1 B free. The run went on"},
        ],
    });
    let says = Says {
        log: Some("/log"),
        notes: true,
        warnings: true,
    };
    let text = result(&doc, 20, says);
    assert!(
        text.contains("\nwarning[FG8036]: / has 1 B free. The run went on\n"),
        "{text}"
    );
    assert!(!text.contains("FG2049"), "{text}");
}

#[test]
fn a_service_wait_names_both_parts_of_the_grant() {
    let wait = fastgate_status::wait::QueueWait {
        place: 1,
        waiting: 1,
        threads: 24,
        memory: 13 << 30,
        service_bytes: 9 << 30,
        why: String::new(),
        start_ms: None,
        holders: vec![],
    };
    let text = wait_text(&wait, None);
    assert!(
        text.contains("4.0 GiB for the run and 9.0 GiB for its services"),
        "{text}"
    );
}
