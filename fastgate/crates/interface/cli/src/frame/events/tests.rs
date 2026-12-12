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
    for mode in [Mode::Json, Mode::Agent, Mode::Headless, Mode::Live] {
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

#[test]
fn a_split_target_gives_the_run_its_cpu_but_leaves_the_waiting_unknown() {
    let doc = json!({"targets": [
            {"name": "unit", "status": "passed", "wall_ms": 10_000.0,
             "cpu_ms": 5_000, "waiting_ms": 2_000},
            {"name": "suite", "status": "passed", "wall_ms": 10_000.0,
             "cpu_ms": 30_000, "waiting_ms": null},
        ]
    });
    assert_eq!(observe::run_busy(&doc, 10_000), (Some(3.5), None));
}

#[test]
fn a_target_that_ran_unmeasured_makes_the_run_unknown_and_one_that_never_ran_does_not() {
    let measured = json!({"name": "unit", "status": "passed", "wall_ms": 4_000.0,
                          "cpu_ms": 2_000, "waiting_ms": 1_000});
    let never = json!({"name": "lint", "status": "not_run", "wall_ms": 0, "cpu_ms": null,
                       "waiting_ms": null});
    let doc = json!({"targets": [measured, never]});
    assert_eq!(observe::run_busy(&doc, 4_000), (Some(0.5), Some(0.25)));
    // Timed out after 1.5 s with no cgroup: its CPU is not in any sum.
    let timed_out = json!({"name": "e2e", "status": "not_run", "wall_ms": 1_500.0,
                           "cpu_ms": null, "waiting_ms": null});
    let doc = json!({"targets": [measured, never, timed_out]});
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

#[test]
fn oversized_stages_never_turn_a_green_events_run_red() {
    let mut doc = says_green();
    doc["padding"] = json!("x".repeat(emit::JOB_REPORT_LIMIT + 63 * 1024));
    doc["stages"] = json!(
        (0..500)
            .map(|i| json!({
                "name": format!("stage_{i}"),
                "process": "worker",
                "start_ms": 0.0,
                "end_ms": 1.0,
            }))
            .collect::<Vec<_>>()
    );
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
    assert!(event["report"].get("stages").is_none());
    assert_eq!(event["report"]["stages_omitted"], true);
}

fn strip_trace(doc: &mut Value) {
    if let Some(fields) = doc.as_object_mut() {
        fields.remove("stages");
        fields.remove("counts");
        fields.remove("stages_omitted");
    }
}

fn sample_trace_fields() -> (Value, Value) {
    let stages = json!([
        {"name": "cli_parse", "process": "starter", "start_ms": 0.0, "end_ms": 1.2},
        {"name": "config_load", "process": "starter", "start_ms": 1.2, "end_ms": 2.4}
    ]);
    let counts = json!({
        "git_processes": 14, "config_loads": 3, "cargo_metadata_calls": 1,
        "rustc_version_calls": 1, "list_calls": 0, "worker_processes": 1,
        "case_temp_dirs": 0, "poll_wakeups": 37, "input_snapshots": 34,
        "child_processes": 28, "re_execs": 1,
    });
    (stages, counts)
}

fn run_event_summary_with_limit(mut doc: Value, exit: u8, limit: usize) -> (u8, Value) {
    let mut printed = Printed {
        run_document: None,
        stdout: String::new(),
        stderr: String::new(),
        exit,
        signal: None,
    };
    event_summary_with_limit(&mut printed, &mut doc, 0, 0, limit);
    let event: Value = serde_json::from_str(&printed.stdout).unwrap();
    (printed.exit, event["report"].clone())
}

#[test]
fn events_sweep_trace_never_changes_exit_or_non_trace_fields_near_limit() {
    let base = says_green();
    let base_len = wire::summary_with_limit(0, 0, None, &base, wire::SUMMARY_LIMIT)
        .unwrap()
        .len();
    let limit = 2048;
    let (stages, counts) = sample_trace_fields();
    let pad_key_overhead = "\"padding\":\"\",".len();
    let center = limit - base_len - pad_key_overhead;
    for pad in center.saturating_sub(620)..=(center + 40) {
        let mut plain = base.clone();
        plain["padding"] = json!("x".repeat(pad));
        let mut traced = plain.clone();
        traced["stages"] = stages.clone();
        traced["counts"] = counts.clone();
        let (exit_plain, report_plain) = run_event_summary_with_limit(plain, 0, limit);
        let (exit_traced, mut report_traced) = run_event_summary_with_limit(traced, 0, limit);
        assert_eq!(exit_traced, exit_plain, "exit mismatch at pad={pad}");
        strip_trace(&mut report_traced);
        assert_eq!(report_traced, report_plain, "report mismatch at pad={pad}");
    }
    // Also verify the production SUMMARY_LIMIT boundary directly.
    let prod_center = wire::SUMMARY_LIMIT - base_len - pad_key_overhead;
    for pad in (prod_center - 30)..=(prod_center + 5) {
        let mut plain = base.clone();
        plain["padding"] = json!("x".repeat(pad));
        let mut traced = plain.clone();
        traced["stages"] = stages.clone();
        traced["counts"] = counts.clone();
        let (exit_plain, report_plain) =
            run_event_summary_with_limit(plain, 0, wire::SUMMARY_LIMIT);
        let (exit_traced, mut report_traced) =
            run_event_summary_with_limit(traced, 0, wire::SUMMARY_LIMIT);
        assert_eq!(exit_traced, exit_plain, "prod exit mismatch at pad={pad}");
        strip_trace(&mut report_traced);
        assert_eq!(
            report_traced, report_plain,
            "prod report mismatch at pad={pad}"
        );
    }
}

#[test]
fn events_sweep_trace_never_displaces_insights_or_failure_output() {
    let mut base = says_green();
    base["exit_code"] = json!(1);
    base["ok"] = json!(false);
    base["verdict"] = json!({"state": "red"});
    base["insights"] = json!([{"message": "a".repeat(120)}]);
    base["failure_output"] = json!({
        "cases": [{"case": "c", "target": "t", "text": "b".repeat(160)}],
        "bytes_dropped": 0,
    });
    let base_len = wire::summary_with_limit(0, 0, None, &base, wire::SUMMARY_LIMIT)
        .unwrap()
        .len();
    let limit = 2048;
    let (stages, counts) = sample_trace_fields();
    let pad_key_overhead = "\"padding\":\"\",".len();
    let full_fit = limit - base_len - pad_key_overhead;
    for pad in full_fit.saturating_sub(350)..=(full_fit + 350) {
        let mut plain = base.clone();
        plain["padding"] = json!("x".repeat(pad));
        let mut traced = plain.clone();
        traced["stages"] = stages.clone();
        traced["counts"] = counts.clone();
        let (exit_plain, report_plain) = run_event_summary_with_limit(plain, 1, limit);
        let (exit_traced, mut report_traced) = run_event_summary_with_limit(traced, 1, limit);
        assert_eq!(exit_traced, exit_plain, "exit mismatch at pad={pad}");
        strip_trace(&mut report_traced);
        assert_eq!(report_traced, report_plain, "report mismatch at pad={pad}");
    }
}

#[test]
fn saved_report_drops_stages_above_512_kib_and_keeps_counts() {
    let dir = tempfile::tempdir().expect("a log folder");
    let (_, counts) = sample_trace_fields();

    // Case 1: doc + stages > 512 KiB, doc without stages fits with stages_omitted.
    let log1 = dir.path().join("run1.log");
    let file1 = log::LogFile::open(LogPlace::named(&log1)).expect("open log1");
    let mut doc = says_green();
    doc["verdict"] = json!({"state": "green", "reason": "ok"});
    doc["counts"] = counts.clone();
    doc["stages"] = json!(
        (0..4000)
            .map(|i| json!({
                "name": format!("stage_{i}"),
                "process": "worker",
                "target": "t",
                "start_ms": i as f64,
                "end_ms": (i + 1) as f64,
            }))
            .collect::<Vec<_>>()
    );
    assert!(serde_json::to_string_pretty(&doc).unwrap().len() > 512 << 10);
    log::keep(Some(file1), &doc);
    let bytes = std::fs::read(log1.with_extension("report.json")).expect("saved report1");
    assert!(
        bytes.len() <= 512 << 10,
        "exceeded 512 KiB: {}",
        bytes.len()
    );
    let report: Value = serde_json::from_slice(&bytes).expect("report1 JSON");
    assert!(report.get("stages").is_none());
    assert_eq!(report["stages_omitted"], true);
    assert_eq!(report["counts"], counts);

    // Case 2: doc without stages is right below 512 KiB so stages_omitted would push it over.
    let log2 = dir.path().join("run2.log");
    let file2 = log::LogFile::open(LogPlace::named(&log2)).expect("open log2");
    let mut tight = says_green();
    tight["verdict"] = json!({"state": "green", "reason": "ok"});
    tight["counts"] = counts.clone();
    tight["padding"] = json!("");
    let base_len = serde_json::to_string_pretty(&tight).unwrap().len();
    tight["padding"] = json!("x".repeat((512 << 10) - base_len - 5));
    tight["stages"] =
        json!([{"name": "cli_parse", "process": "starter", "start_ms": 0.0, "end_ms": 1.0}]);
    log::keep(Some(file2), &tight);
    let bytes2 = std::fs::read(log2.with_extension("report.json")).expect("saved report2");
    assert!(
        bytes2.len() <= 512 << 10,
        "exceeded 512 KiB: {}",
        bytes2.len()
    );
    let report2: Value = serde_json::from_slice(&bytes2).expect("report2 JSON");
    assert!(report2.get("stages").is_none());
    assert!(report2.get("stages_omitted").is_none());
    assert_eq!(report2["counts"], counts);
}
