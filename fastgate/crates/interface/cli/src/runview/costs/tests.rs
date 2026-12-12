use super::*;
use fastgate_base::trace::{ProcessRole, StageSpan};
use serde_json::json;
use std::path::Path;

fn origin(home: &Path) -> Origin {
    let located = fastgate_store::Located {
        path: home.join("home"),
        source: fastgate_store::Source::Variable,
    };
    Origin {
        home: Home::open(&located).expect("home"),
        project: Some(ProjectId::explicit("p").expect("project")),
        root: home.to_owned(),
        commit: None,
        filter: None,
    }
}

fn stages(whole_ms: u64, spans: &[(&str, Option<&str>, f64, f64)]) -> Stages {
    let trace = TracePacket {
        stages: spans
            .iter()
            .map(|(name, target, start_ms, end_ms)| StageSpan {
                name: (*name).into(),
                process: ProcessRole::Worker,
                target: target.map(str::to_owned),
                start_ms: *start_ms,
                end_ms: *end_ms,
                total_ms: None,
                calls: None,
            })
            .collect(),
        ..TracePacket::default()
    };
    // The report's clock started 10 ms after the program.
    Stages::new(
        trace,
        whole_ms as f64 + 10.0,
        Duration::from_millis(whole_ms),
    )
}

fn target(name: &str, status: &str) -> Value {
    json!({
        "name": name, "status": status, "wall_ms": 100.0, "log": "/l",
        "write_bytes": 4096, "write_source": "io.stat", "write_reason": null,
        "build_placement": "disk", "build_placement_reason": "no budget",
        "cpu_ms": 250, "waiting_ms": 3, "peak_bytes": 9,
        "phases": {"build_ms": 60, "build_cpu_ms": null, "test_ms": 40, "lock_wait_ms": null},
        "cases": {"selected": 5, "passed": 2, "failed": 1, "not_run": 1, "unjudged": 1, "skipped": 0},
    })
}

fn run(doc: &Value, stages: &Stages, exit: u8) -> Option<Command> {
    let dir = tempfile::tempdir().expect("temp");
    let whole = Duration::from_millis(200);
    of("run", origin(dir.path()), doc, &[], (stages, whole, exit)).map(|costs| costs.command)
}

#[test]
fn a_report_gives_each_target_its_costs_and_the_parts_fill_the_whole_time() {
    let doc = json!({
        "run_id": "r1",
        "targets": [target("api", "passed"), {
            "name": "web", "status": "passed", "wall_ms": 0.0, "reused": {"origin": "r0", "passed": 4}
        }],
        "admission_waits": {"t": {"target": "api", "last": {"elapsed_ms": 9, "detail": "memory"}}},
    });
    let stages = stages(
        200,
        &[
            ("queue_admission", None, 20.0, 50.0),
            ("build_compile_link", Some("api"), 60.0, 120.0),
            ("test_run", Some("api"), 120.0, 160.0),
        ],
    );
    let command = run(&doc, &stages, 0).expect("kept");
    assert_eq!(command.id, "r1");
    let parts = command.parts.expect("parts");
    assert_eq!(parts.total(), command.whole);
    assert_eq!(parts.built, Duration::from_millis(60));
    assert_eq!(command.wait_reason.as_deref(), Some("memory"));
    let [api] = command.targets.as_slice() else {
        panic!("a reused pass is no run: {:?}", command.targets);
    };
    assert_eq!(api.writes, Ok((4096, "io.stat".into())));
    let ms = Duration::from_millis;
    assert_eq!(api.span, Some((ms(50), ms(150))), "on the report's clock");
    assert_eq!(api.cases.expect("cases").not_run, 2);
    assert_eq!(command.reused[0].origin, "r0");
}

#[test]
fn what_a_report_does_not_know_stays_unknown_with_its_reason() {
    let mut blind = target("api", "passed");
    blind["write_bytes"] = Value::Null;
    blind["write_source"] = json!("unknown");
    blind["write_reason"] = json!("overlapped");
    blind["cpu_ms"] = Value::Null;
    blind["phases"] = Value::Null;
    let mut waiting = target("web", "not_run");
    waiting["wall_ms"] = json!(0.0);
    let doc = json!({"run_id": "r", "targets": [blind, waiting]});
    let stages = stages(200, &[]).without(Some("cut"));
    let command = run(&doc, &stages, 3).expect("kept");
    assert_eq!(command.parts, Err("cut".into()));
    let [api, web] = command.targets.as_slice() else {
        panic!("{:?}", command.targets);
    };
    assert_eq!(api.writes, Err("overlapped".into()));
    assert!(api.cpu.is_err() && api.phases.is_err());
    assert_eq!(web.writes, Err("it never started".into()));
    assert!(web.wall.is_zero());
}

#[test]
fn a_run_with_nothing_to_do_is_not_kept_and_one_that_could_not_work_is() {
    let stages = stages(200, &[]);
    assert!(run(&json!({"targets": []}), &stages, 0).is_none());
    let broken = json!({"diagnostics": [
        {"severity": "warning", "cause": "old key", "location": null},
        {"severity": "error", "cause": "the key `x` is unknown",
         "location": {"file": "fastgate.toml", "line": 3, "column": 1, "key": "x"}},
    ]});
    let command = run(&broken, &stages, 2).expect("kept");
    let [failed] = command.failures.as_slice() else {
        panic!("{:?}", command.failures);
    };
    assert_eq!(failed.status, "not_run");
    assert_eq!(failed.cause.target, "run");
    assert_eq!(failed.cause.location.as_deref(), Some("fastgate.toml:3:1"));
    assert_eq!(failed.cause.lines, ["the key `x` is unknown"]);
    assert_eq!(
        command.parts.expect("parts").ready,
        Duration::from_millis(200)
    );
}

#[test]
fn a_target_that_failed_before_any_case_gives_its_own_error_as_the_cause() {
    let doc = json!({
        "run_id": "r",
        "targets": [target("api", "failed"), target("web", "failed")],
        "failures": [{
            "target": "web", "case": "c", "status": "failed", "why": "failed", "duration_ms": 1.0,
            "location": "a.rs:1:2", "cause": ["left: 1"], "cause_cut": false,
            "same_cause": ["d"], "same_cause_count": 1, "rerun": "fastgate run web", "log": "/w",
        }],
        "diagnostics": [
            {"severity": "error", "cause": "`web` failed", "location": null},
            {"severity": "error", "cause": "`api` did not compile", "location": null},
        ],
    });
    let failures = run(&doc, &stages(200, &[]), 1).expect("kept").failures;
    let shown: Vec<_> = failures
        .iter()
        .map(|f| {
            (
                f.cause.target.as_str(),
                f.case_id.as_str(),
                f.cause.lines[0].as_str(),
            )
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("web", "c", "left: 1"),
            ("api", "", "`api` did not compile")
        ]
    );
    assert_eq!(failures[0].same_cause, 1);
}

#[test]
fn a_gate_is_one_command_with_its_steps_beside_its_targets() {
    let dir = tempfile::tempdir().expect("temp");
    let lint = json!({"units": [
        {"name": "rust", "status": "passed", "findings": []},
        {"name": "web", "status": "failed", "findings": [
            {"file": "a.ts", "line": 4, "column": null, "rule": "no-unused", "message": "unused x"},
        ]},
    ]});
    let tests = json!({"run_id": "r9", "targets": [target("api", "passed")]});
    let rung = |name, status, details| Rung {
        name,
        status,
        elapsed: Duration::from_millis(30),
        details,
        writes: Ok((7, "getrusage".into())),
    };
    let rungs = [
        rung("lint", "failed", &lint),
        rung("test", "passed", &tests),
    ];
    let costs = of(
        "gate",
        origin(dir.path()),
        &json!({"lease": "l1"}),
        &rungs,
        (&stages(200, &[]), Duration::from_millis(200), 1),
    )
    .expect("kept");
    let command = costs.command;
    assert_eq!(
        command.id, "r9",
        "the same name its tests have in the history"
    );
    let kinds: Vec<_> = command.targets.iter().map(|t| t.kind.as_str()).collect();
    assert_eq!(kinds, ["test", "lint"]);
    let [finding] = command.failures.as_slice() else {
        panic!("{:?}", command.failures);
    };
    assert_eq!(finding.cause.lines, ["unused x (no-unused)"]);
    assert_eq!(finding.cause.location.as_deref(), Some("a.ts:4"));
}
