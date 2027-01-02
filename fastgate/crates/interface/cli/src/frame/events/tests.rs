use super::*;

/// A run document that says green, as a worker that saw every target pass writes it.
fn says_green() -> Value {
    json!({
        "schema_version": 2, "command": "run", "ok": true, "exit_code": 0,
        "targets": [], "cases": {"selected": 0}, "failures": [], "diagnostics": [],
    })
}

#[test]
fn oversized_event_retains_the_refused_verdict() {
    let dir = tempfile::tempdir().expect("a log folder");
    let log = dir.path().join("run.log");
    let stream = Stream::start(Mode::Events, 30);
    stream.live.plan(Plan {
        limits: Default::default(),
        kinds: None,
        targets: Vec::new(),
        header: "nothing".into(),
        log: Some(Ok(LogPlace::named(&log))),
        theme: None,
    });
    let mut doc = says_green();
    doc["no_work"] = json!("every_change_ignored");
    doc["oversized"] = json!("x".repeat(emit::JOB_REPORT_LIMIT + 64 * 1024));
    let mut summary = Value::Null;
    let exit = stream.finish_with(Printed::new(0, doc.to_string(), String::new()), |printed| {
        summary = serde_json::from_str(&printed.stdout).expect("summary");
        Ok(())
    });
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
    let (exit, report) = summarized(doc, 1, wire::SUMMARY_LIMIT);
    assert_eq!(exit, 1);
    assert_eq!(report["verdict"]["state"], "red");
    assert_eq!(report["failure_output"]["bytes_dropped"], 2060);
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
            limits: Default::default(),
            kinds: None,
            targets: Vec::new(),
            header: "nothing".into(),
            log: Some(Ok(LogPlace::named(&log))),
            theme: None,
        });
        let json = mode.json();
        let exit = stream.finish_with(
            if json {
                Printed::new(3, says_green().to_string(), String::new())
            } else {
                Printed {
                    run_document: Some(says_green()),
                    ..Printed::new(3, String::new(), String::new())
                }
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
fn the_settled_report_keeps_the_starters_core_limit() {
    use fastgate_queue::machine::{By, Limit};

    let finish = |limits: RunLimits, doc: Value, exit: u8| {
        let dir = tempfile::tempdir().expect("a log folder");
        let log = dir.path().join("run.log");
        let stream = Stream::start(Mode::Agent, 30);
        stream.live.plan(Plan {
            limits,
            kinds: None,
            targets: Vec::new(),
            header: "nothing".into(),
            log: Some(Ok(LogPlace::named(&log))),
            theme: None,
        });
        let printed = Printed {
            run_document: Some(doc),
            ..Printed::new(exit, String::new(), String::new())
        };
        assert_eq!(stream.finish_with(printed, |_| Ok(())), exit);
        let bytes = std::fs::read(dir.path().join("run.report.json")).expect("the report");
        serde_json::from_slice::<Value>(&bytes).expect("JSON")
    };
    let quota = RunLimits {
        cores: Some(Limit {
            threads: 4,
            of: 32,
            by: By::Quota,
        }),
        serial: None,
    };
    let mut run_doc = says_green();
    run_doc["no_work"] = json!("every_change_ignored");
    let limited = finish(quota, run_doc.clone(), 0);
    assert_eq!(limited["cores"]["by"], "quota", "{limited}");
    assert_eq!(limited["cores"]["threads"], 4, "{limited}");
    assert_eq!(limited["cores"]["of"], 32, "{limited}");
    let plain = finish(RunLimits::default(), run_doc, 0);
    assert!(plain.get("cores").is_none(), "{plain}");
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
fn a_kind_counts_its_commands_once_and_a_missing_reading_stays_unknown() {
    let mut doc = json!({
        "kinds": [
            {"name": "lint", "status": "passed", "elapsed_ms": 500, "cpu_ms": 800},
            {"name": "tests", "status": "passed", "elapsed_ms": 500},
        ],
        "targets": [
            {"kind": "lint", "wall_ms": 200, "cpu_ms": 300},
            {"kind": "lint", "wall_ms": 300},
            {"kind": "tests", "wall_ms": 500, "cpu_ms": 400},
        ]
    });
    assert_eq!(observe::run_busy(&doc, 1_000), (Some(1.2), None));
    for target in doc["targets"].as_array_mut().unwrap() {
        target["waiting_ms"] = json!(100);
    }
    assert_eq!(observe::run_busy(&doc, 1_000), (Some(1.2), Some(0.3)));
    doc["kinds"][0]["cpu_ms"] = Value::Null;
    assert_eq!(observe::run_busy(&doc, 1_000), (None, Some(0.3)));
}

#[test]
fn a_fully_reused_split_has_no_cpu_sample_to_add_to_a_measured_run() {
    let cached = json!({"name": "suite", "status": "passed", "wall_ms": 30.0,
                        "reused": {"origin": "first", "passed": 1}, "cpu_ms": null,
                        "parts": [{"status": "passed", "wall_ms": 0.0,
                                   "reused": {"origin": "first", "passed": 1}}]});
    let fresh = json!({"name": "unit", "wall_ms": 2_000.0, "cpu_ms": 1_000, "waiting_ms": 200});
    let mut doc = json!({"targets": [cached]});
    assert_eq!(observe::run_busy(&doc, 2_000), (None, None));
    doc["targets"] = json!([cached, fresh]);
    assert_eq!(observe::run_busy(&doc, 2_000), (Some(0.5), Some(0.1)));
    doc["targets"][0]["parts"][0]["wall_ms"] = json!(1);
    assert_eq!(observe::run_busy(&doc, 2_000), (None, None));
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
    let (exit, report) = summarized(doc, 0, wire::SUMMARY_LIMIT);
    assert_eq!(exit, 0);
    assert_eq!(report["ok"], true);
    assert!(report.get("stages").is_none());
    assert_eq!(report["stages_omitted"], true);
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
        "case_temp_dirs": 0, "poll_wakeups": 37, "input_snapshots": 34, "files_hashed": 12,
        "ignored_inventories": 4, "ignored_walks": 6, "ignored_folder_reads": 9,
        "ignored_record_reads": 2, "ignored_files_stamped": 5, "child_processes": 28, "re_execs": 1,
    });
    (stages, counts)
}

/// The exit of a run whose final event holds `doc` within `limit` bytes, and the report it sends.
fn summarized(mut doc: Value, exit: u8, limit: usize) -> (u8, Value) {
    let mut printed = Printed::new(exit, String::new(), String::new());
    event_summary_with_limit(&mut printed, &mut doc, 0, 0, limit);
    let event: Value = serde_json::from_str(&printed.stdout).unwrap();
    (printed.exit, event["report"].clone())
}

/// The padding that makes the final event of `base` fill `limit`.
fn full_fit(base: &Value, limit: usize) -> usize {
    let event = wire::summary_with_limit(0, 0, None, base, wire::SUMMARY_LIMIT).unwrap();
    limit - event.len() - "\"padding\":\"\",".len()
}

/// With each padding in `pads`, a trace changes neither the exit nor any other field.
fn trace_changes_nothing(
    base: &Value,
    exit: u8,
    limit: usize,
    pads: std::ops::RangeInclusive<usize>,
) {
    let (stages, counts) = sample_trace_fields();
    for pad in pads {
        let mut plain = base.clone();
        plain["padding"] = json!("x".repeat(pad));
        let mut traced = plain.clone();
        traced["stages"] = stages.clone();
        traced["counts"] = counts.clone();
        let mut traced = summarized(traced, exit, limit);
        strip_trace(&mut traced.1);
        assert_eq!(
            traced,
            summarized(plain, exit, limit),
            "mismatch at pad={pad}"
        );
    }
}

#[test]
fn events_sweep_trace_never_changes_exit_or_non_trace_fields_near_a_small_limit() {
    let base = says_green();
    let center = full_fit(&base, 2048);
    trace_changes_nothing(&base, 0, 2048, center.saturating_sub(620)..=(center + 40));
}

/// The same at the production limit, for the paddings that are `offsets` away from the one that
/// fills it.
fn trace_changes_nothing_at_the_production_limit(offsets: std::ops::RangeInclusive<isize>) {
    let base = says_green();
    let center = full_fit(&base, wire::SUMMARY_LIMIT);
    let pad = |offset: isize| center.strict_add_signed(offset);
    let pads = pad(*offsets.start())..=pad(*offsets.end());
    trace_changes_nothing(&base, 0, wire::SUMMARY_LIMIT, pads);
}

/// One test for each range of offsets, because a report of that size takes a second to write, and
/// one that the ranges leave no offset out.
macro_rules! trace_near_the_production_limit {
    ($($test:ident: $offsets:expr,)*) => {
        $(
            #[test]
            fn $test() {
                trace_changes_nothing_at_the_production_limit($offsets);
            }
        )*

        #[test]
        fn events_sweep_at_the_production_limit_leaves_no_offset_out() {
            let swept: Vec<isize> = [$($offsets),*].into_iter().flatten().collect();
            assert_eq!(swept, (-30..=5).collect::<Vec<_>>());
        }
    };
}

trace_near_the_production_limit! {
    events_sweep_from_30_below_the_production_limit: -30..=-25,
    events_sweep_from_24_below_the_production_limit: -24..=-19,
    events_sweep_from_18_below_the_production_limit: -18..=-13,
    events_sweep_from_12_below_the_production_limit: -12..=-7,
    events_sweep_from_6_below_the_production_limit: -6..=-1,
    events_sweep_from_the_production_limit_on: 0..=5,
}

#[test]
fn events_sweep_trace_never_displaces_failure_output() {
    let mut base = says_green();
    base["exit_code"] = json!(1);
    base["ok"] = json!(false);
    base["verdict"] = json!({"state": "red"});
    base["failure_output"] = json!({
        "cases": [{"case": "c", "target": "t", "text": "b".repeat(160)}],
        "bytes_dropped": 0,
    });
    let center = full_fit(&base, 2048);
    trace_changes_nothing(&base, 1, 2048, center.saturating_sub(350)..=(center + 350));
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

/// A gate that begins again is one command to the one who watches: its time goes on, what it had
/// passed counts once the next plan says so, and only the new selection has a time of its own.
#[test]
fn a_command_that_begins_again_says_why_and_goes_on_with_its_time() {
    use fastgate_base::progress::State;
    let test = |name: &str| crate::runview::model::Planned {
        name: name.into(),
        filter: None,
        median: None,
        cases: None,
        needs: Vec::new(),
    };
    let stream = Stream::since(
        Instant::now() - std::time::Duration::from_secs(100),
        Mode::Live,
        30,
    );
    let live = &stream.live;
    let plan = || {
        live.plan(Plan {
            limits: Default::default(),
            kinds: None,
            targets: vec![test("early"), test("work")],
            header: "all".into(),
            log: None,
            theme: None,
        });
    };
    let now = || {
        let state = live.lock();
        let snap = state.progress.snapshot(Instant::now()).expect("a plan");
        let runs = |t: &&crate::runview::model::TargetSnapshot| t.state == State::Building;
        let running = snap.targets.iter().filter(runs).count();
        (snap.targets_ended, running, snap.spent_ms >= 100_000)
    };
    let start = |name: &str| {
        let target = name.to_owned();
        live.observe(None, seen::Seen::Start { target, part: None });
    };
    plan();
    live.queue(fastgate_status::wait::QueueWait {
        service_bytes: 0,
        place: 1,
        waiting: 1,
        threads: 1,
        memory: 1,
        why: String::new(),
        holders: Vec::new(),
        start_ms: None,
    });
    live.again("a file changed");
    plan();
    start("early");
    start("work");
    live.observe(None, seen::Seen::reused("early"));
    assert_eq!(now(), (1, 1, true));
    live.again("it was stopped");
    assert_eq!(now(), (1, 0, true), "nothing runs until the next plan");
    let running = live.lock().progress.at_stop(Instant::now()).to_vec();
    assert_eq!(running, [""; 0]);
    plan();
    assert_eq!(now(), (0, 0, true));
    live.observe(None, seen::Seen::reused("early"));
    assert_eq!(now(), (1, 0, true));

    let state = live.lock();
    let words = |fact: &fastgate_tui::run::Fact| fact.text.clone();
    let phases = state.progress.phases.iter().map(|said| {
        let words: Vec<_> = said.words.iter().chain(&said.details).map(words).collect();
        let text = format!("{} {}", said.verb, words.join(" "));
        text.split(" in ").next().unwrap_or_default().to_owned()
            + if text.contains(" in 1m40s ") {
                " in 1m40s"
            } else {
                ""
            }
    });
    let phases: Vec<_> = phases.collect();
    assert_eq!(phases[0], "Selected 2 checks in 1m40s");
    assert_eq!(phases[1].split(' ').next(), Some("Waited"), "{phases:?}");
    assert_eq!(phases[2], "Began again a file changed");
    let rest = [
        "Selected 2 checks",
        "Began again it was stopped",
        "Selected 2 checks",
    ];
    assert_eq!(phases[3..], rest);
}
