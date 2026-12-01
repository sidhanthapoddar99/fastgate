use super::*;
use crate::runview::model::{Model, Planned};
use serde_json::json;
use std::time::Duration;

fn printed() -> Printed {
    Printed {
        signal: None,
        run_document: None,
        stdout: "the verbose text".into(),
        stderr: "warning: a note the log keeps\n".into(),
        exit: 0,
    }
}

fn failure(case: &str, cause: &[&str]) -> Value {
    json!({
        "target": "studio-access",
        "case": case,
        "status": "failed",
        "why": "failed",
        "duration_ms": 12.0,
        "location": "src/grants.rs:88",
        "cause": cause,
        "cause_cut": false,
        "same_cause": [],
        "same_cause_count": 0,
        "rerun": format!("fast-gate run studio-access --case '{case}'"),
        "log": "/runs/r/studio-access.log",
    })
}

fn doc(state: &str, failures: Vec<Value>) -> Value {
    let failed = failures.len();
    let first = failures.first().cloned().unwrap_or(Value::Null);
    json!({
        "verdict": {
            "state": state,
            "reason": "",
            "targets": {"selected": 14, "passed": 3, "failed": usize::from(failed > 0) * 2, "cached": 9, "not_run": 0, "no_tests": 0},
            "elapsed_ms": 102_400,
            "first_failure": first,
        },
        "next_action": if failed > 0 { json!({"kind": "fix", "location": "src/grants.rs:88"}) } else { Value::Null },
        "cases": {"selected": 1203, "passed": 1203 - failed, "failed": failed},
        "failures": failures,
        "targets": [{"name": "studio-access"}],
        "effective_width": 3.8,
        "waiting_share": 0.35,
        "width": 32,
    })
}

#[test]
fn a_green_run_prints_three_lines_with_the_start() {
    let mut out = printed();
    end(
        &mut out,
        &doc("green", Vec::new()),
        30,
        Some("/tmp/fast-gate/r/run.log"),
    );
    assert_eq!(
        out.stdout,
        "fast-gate run: green · 14 targets · 1,203 cases · 1m42s · 9 cached · width 3.8 of 32 · waiting 35%\n\
         log: /tmp/fast-gate/r/run.log\n"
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
    end(&mut out, &doc("red", many), 30, Some("/tmp/r/run.log"));
    let lines: Vec<&str> = out.stdout.lines().collect();
    assert!(
        lines.len() < 30,
        "{} lines with the start line",
        lines.len() + 1
    );
    assert_eq!(
        lines[0],
        "fast-gate run: red · 2 of 14 targets failed · 1,203 cases, 40 failed · 1m42s · 9 cached · width 3.8 of 32 · waiting 35%"
    );
    assert_eq!(
        lines[1],
        "✗ studio-access grants::case_0 src/grants.rs:88 left 3, right 4"
    );
    assert_eq!(
        lines[4],
        "  rerun: fast-gate run studio-access --case 'grants::case_0'"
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
fn an_unmeasured_run_says_its_width_is_unknown_never_zero() {
    let mut unmeasured = doc("green", Vec::new());
    unmeasured["effective_width"] = Value::Null;
    unmeasured["waiting_share"] = Value::Null;
    let mut out = printed();
    end(&mut out, &unmeasured, 30, None);
    assert_eq!(
        out.stdout,
        "fast-gate run: green · 14 targets · 1,203 cases · 1m42s · 9 cached · width unknown\n"
    );
    assert_eq!(
        busy_text(&json!({"effective_width": 0.0, "waiting_share": 1.0}), None),
        "width 0.0 · waiting 100%",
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
        median: median.map(Duration::from_secs),
        cases,
    };
    let known = Model::new(
        origin,
        vec![plan(Some(100), Some(1203)), plan(Some(40), Some(1))],
    );
    assert_eq!(
        start_line(&known.snapshot(origin)),
        "fast-gate run: 2 targets · about 1,204 cases · about 1m40s"
    );
    let unknown = Model::new(origin, vec![plan(None, None)]);
    assert_eq!(
        start_line(&unknown.snapshot(origin)),
        "fast-gate run: 1 target · cases unknown · time unknown"
    );
    assert_eq!(
        heartbeat(&unknown.snapshot(origin + Duration::from_secs(60))),
        "… 1m00s · 0 of 1 targets done · 0 cases · unknown left"
    );
}
