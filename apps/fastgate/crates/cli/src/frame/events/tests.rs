use super::*;

/// A run document that says green, as a worker that saw every target pass writes it.
fn says_green() -> Value {
    json!({
        "schema_version": 1, "command": "run", "ok": true, "exit_code": 0,
        "targets": [], "cases": {"selected": 0}, "failures": [], "diagnostics": [],
    })
}

#[test]
fn oversized_event_retains_the_refused_verdict() {
    let dir = tempfile::tempdir().expect("a log folder");
    let log = dir.path().join("run.log");
    let stream = Stream::start(Mode::Events, 30);
    stream.live.plan(Plan {
        targets: Vec::new(),
        header: "nothing".into(),
        log: Some(Ok(LogPlace::named(&log))),
        theme: None,
    });
    let mut doc = says_green();
    doc["no_work"] = json!("every_change_ignored");
    doc["oversized"] = json!("x".repeat(emit::JOB_REPORT_LIMIT + 64 * 1024));
    let mut summary = Value::Null;
    let exit = stream.finish_with(
        Printed {
            signal: None,
            run_document: None,
            stdout: doc.to_string(),
            stderr: String::new(),
            exit: 0,
        },
        |printed| {
            summary = serde_json::from_str(&printed.stdout).expect("summary");
            Ok(())
        },
    );
    assert_eq!(exit, 3);
    let bytes = std::fs::read(log.with_extension("report.json")).expect("saved report");
    let report: Value = serde_json::from_slice(&bytes).expect("report JSON");
    assert_eq!(report["exit_code"], summary["report"]["exit_code"]);
    assert_eq!(report["verdict"]["state"], "could_not_run");
}

#[test]
fn failure_output_can_be_omitted_to_fit_the_final_event() {
    let mut doc = says_green();
    doc["exit_code"] = json!(1);
    doc["ok"] = json!(false);
    doc["verdict"] = json!({"state": "red"});
    doc["padding"] = json!("x".repeat(emit::JOB_REPORT_LIMIT + 63 * 1024));
    doc["failure_output"] = json!({
        "cases": [{"case": "case", "target": "target", "text": "a".repeat(2048)}],
        "bytes_dropped": 12,
    });
    let mut printed = Printed {
        run_document: None,
        stdout: String::new(),
        stderr: String::new(),
        exit: 1,
        signal: None,
    };
    event_summary(&mut printed, &mut doc, 0, 0);
    let event: Value = serde_json::from_str(&printed.stdout).unwrap();
    assert_eq!(printed.exit, 1);
    assert_eq!(event["report"]["verdict"]["state"], "red");
    assert_eq!(event["report"]["failure_output"]["bytes_dropped"], 2060);
}

/// A run in `mode` whose document says green but whose process returns 3: the report the log
/// keeps, and the printed document, say what the process returns.
#[test]
fn the_settled_report_never_says_green_for_a_run_that_was_not() {
    for mode in [
        Mode::Json,
        Mode::Agent,
        Mode::Headless,
        Mode::Text,
        Mode::Live,
    ] {
        let dir = tempfile::tempdir().expect("a log folder");
        let log = dir.path().join("run.log");
        let stream = Stream::start(mode, 30);
        stream.live.plan(Plan {
            targets: Vec::new(),
            header: "nothing".into(),
            log: Some(Ok(LogPlace::named(&log))),
            theme: None,
        });
        let json = mode.json();
        let exit = stream.finish_with(
            Printed {
                signal: None,
                run_document: (!json).then(says_green),
                stdout: if json {
                    says_green().to_string()
                } else {
                    String::new()
                },
                stderr: String::new(),
                exit: 3,
            },
            |printed| {
                if json {
                    let doc: Value =
                        serde_json::from_str(&printed.stdout).expect("a JSON document");
                    assert_eq!(doc["ok"], false, "{mode:?}");
                    assert_eq!(doc["exit_code"], 3, "{mode:?}");
                }
                Ok(())
            },
        );
        assert_eq!(exit, 3, "{mode:?}");
        let report = std::fs::read(dir.path().join("run.report.json")).expect("the report");
        let report: Value = serde_json::from_slice(&report).expect("JSON");
        let said = |doc: &Value| (doc["ok"].clone(), doc["exit_code"].clone());
        assert_eq!(
            said(&report),
            (json!(false), json!(3)),
            "{mode:?}: {report}"
        );
    }
}

/// A run document's targets, with its cache's notes.
fn ran(targets: Value, cache: Value) -> Value {
    json!({"targets": targets, "cache": cache})
}

#[test]
fn a_split_target_gives_the_run_its_cpu_but_leaves_the_waiting_unknown() {
    let doc = ran(
        json!([
            {"name": "unit", "status": "passed", "wall_ms": 10_000.0,
             "cpu_ms": 5_000, "waiting_ms": 2_000},
            {"name": "suite", "status": "passed", "wall_ms": 10_000.0,
             "cpu_ms": 30_000, "waiting_ms": null},
        ]),
        json!([]),
    );
    assert_eq!(observe::run_busy(&doc, 10_000), (Some(3.5), None));
}

#[test]
fn a_target_that_ran_unmeasured_makes_the_run_unknown_and_one_that_never_ran_does_not() {
    let measured = json!({"name": "unit", "status": "passed", "wall_ms": 4_000.0,
                          "cpu_ms": 2_000, "waiting_ms": 1_000});
    let never = json!({"name": "lint", "status": "not_run", "wall_ms": 0, "cpu_ms": null,
                       "waiting_ms": null});
    let cached = json!({"name": "docs", "status": "passed", "wall_ms": 900.0, "cpu_ms": null,
                        "waiting_ms": null});
    let hit = json!([{"target": "docs", "decision": "hit"}]);
    let doc = ran(json!([measured, never, cached]), hit.clone());
    assert_eq!(observe::run_busy(&doc, 4_000), (Some(0.5), Some(0.25)));
    // Timed out after 1.5 s with no cgroup: its CPU is not in any sum.
    let timed_out = json!({"name": "e2e", "status": "not_run", "wall_ms": 1_500.0,
                           "cpu_ms": null, "waiting_ms": null});
    let doc = ran(json!([measured, never, cached, timed_out]), hit);
    assert_eq!(observe::run_busy(&doc, 4_000), (None, None));
}

#[test]
fn oversized_advice_never_changes_the_event_verdict() {
    let mut doc = says_green();
    doc["padding"] = json!("x".repeat(emit::JOB_REPORT_LIMIT + 63 * 1024));
    doc["insights"] = json!([{"message": "a".repeat(2048)}]);
    let mut printed = Printed {
        run_document: None,
        stdout: String::new(),
        stderr: String::new(),
        exit: 0,
        signal: None,
    };
    event_summary(&mut printed, &mut doc, 0, 0);
    let event: Value = serde_json::from_str(&printed.stdout).unwrap();
    assert_eq!(printed.exit, 0);
    assert_eq!(event["report"]["ok"], true);
    assert!(event["report"].get("insights").is_none());
}
