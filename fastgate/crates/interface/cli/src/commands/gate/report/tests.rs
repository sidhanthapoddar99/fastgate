use super::*;

#[test]
fn the_two_checks_can_only_worsen_a_full_gate_and_never_a_test_exit() {
    use fastgate_vulnerabilities::Verdict;

    let judged = |v| Some(Judged::new(v, true, None, Value::Null));
    let mut gate = Report::new(&Mode::All);
    gate.packages = judged(Verdict::Unknown);
    gate.secrets = judged(Verdict::Red);
    assert_eq!(gate.with_checks(0), 1);
    assert_eq!(gate.with_checks(130), 130);
    let mut tests = Report::new(&Mode::Test(Vec::new()));
    tests.secrets = gate.secrets.take();
    assert_eq!(tests.with_checks(0), 0);
    assert_eq!(gate.with_checks(0), 3);
    let refused = gate.refused(fault("the checkout moved"));
    assert_eq!(refused.side_checks().count(), 0);
}

#[test]
fn a_later_refusal_cannot_turn_a_verified_red_rung_into_a_replay() {
    let mut report = Report::new(&Mode::All);
    let row = Row::new(
        Step::Lint,
        Status::Failed,
        Duration::ZERO,
        None,
        String::new(),
    );
    report.rungs.tell(row);
    let report = report.refused(fault("the worker could not retire"));
    assert_eq!(report.exit(), 1);
}

/// A worker without a run leaves no timings, so its report has no such field, and a report without
/// the field reads back as none.
#[test]
fn a_report_with_no_pending_timings_writes_and_reads_no_such_field() {
    let mut report = Report::new(&Mode::All);
    for step in Step::ALL {
        let (status, took) = (Status::Passed, Duration::from_secs(1));
        report
            .rungs
            .tell(Row::new(step, status, took, None, String::new()));
    }
    let doc = serde_json::to_value(&report).expect("the worker's report");
    assert!(doc.get("pending_timings").is_none(), "{doc}");
    let read: Report = serde_json::from_value(doc).expect("the report reads back");
    assert!(read.pending_timings.is_empty());
    let mut coordinator = Report::new(&Mode::All);
    coordinator
        .complete_worker(read, 0)
        .expect("a consistent worker report");
    assert!(coordinator.pending_timings.is_empty());
}

/// What the verdict does not need goes part by part until the report fits.
#[test]
fn a_report_that_is_too_long_drops_its_extras_and_never_its_verdict() {
    let sample = serde_json::json!({
        "target": "t", "kind": "test", "grant_bytes": 1, "peak_bytes": 1
    });
    let mut report = Report::new(&Mode::All);
    report.trace = Some(Default::default());
    let sample = serde_json::from_value(sample).expect("a memory sample");
    report.leaf_insight_memory.push(sample);
    let whole = report.encoded(REPORT_LIMIT).expect("whole").len();
    assert!(report.encoded(whole - 1).is_err());
    assert!(report.drop_extra());
    assert!(report.trace.is_none(), "the stages go first");
    assert!(report.encoded(whole - 1).is_ok());
    while report.drop_extra() {}
    assert!(report.leaf_insight_memory.is_empty());
    assert_eq!(report.exit(), Report::new(&Mode::All).exit());
}

fn timed(run: &str, target: &str) -> Pending {
    let took = json!({"secs": 1, "nanos": 0});
    let run = json!({
        "id": run,
        "timing": {
            "commit": null, "started": {"secs_since_epoch": 1, "nanos_since_epoch": 0}, "width": 1,
            "load_max": null, "over_full": false, "filter": null,
        },
        "targets": [{
            "target": target, "status": "passed", "completion": "Complete", "wall": took,
            "waits": {}, "tests": {}, "tool": null, "peak_bytes": null, "peak_scope": null,
            "log": null,
        }],
        "cases": [], "listed": [],
    });
    serde_json::from_value(run).expect("the times of a run")
}

/// Times that no longer fit are named, because the history lacks them then.
#[test]
fn times_that_do_not_fit_the_report_go_last_and_are_named() {
    let mut report = Report::new(&Mode::All);
    report.trace = Some(Default::default());
    report.pending_timings = vec![timed("r-1", "unit"), timed("r-2", "web")];
    assert!(report.drop_extra() && report.trace.is_none());
    assert!(report.diagnostics.is_empty(), "the stages go first");
    assert!(report.drop_extra() && report.pending_timings.is_empty());
    assert!(!report.drop_extra());
    let said = report.diagnostics.iter().map(|said| said["cause"].as_str());
    let said: Vec<_> = said.map(Option::unwrap_or_default).collect();
    let [unit, web] = said.as_slice() else {
        panic!("{said:?}");
    };
    assert!(unit.contains("`unit`") && web.contains("`web`"), "{said:?}");
}

/// A stopped worker can have a whole report. Its times count only when it is that of this gate.
#[test]
fn a_stopped_worker_leaves_the_times_of_its_own_gate() {
    let worker = |lease: &str| Report {
        lease: Some(lease.into()),
        pending_timings: vec![timed("r-1", "unit")],
        ..Report::new(&Mode::All)
    };
    let mut gate = Report {
        lease: Some("mine".into()),
        ..Report::new(&Mode::All)
    };
    gate.take_times(worker("another"));
    assert!(gate.pending_timings.is_empty());
    gate.take_times(worker("mine"));
    assert_eq!(gate.pending_timings.len(), 1);
}

fn rows(ended: &[(Step, Status)]) -> Report {
    let mut report = Report::new(&Mode::All);
    for (step, status) in ended {
        let row = Row::new(*step, *status, Duration::ZERO, None, String::new());
        report.rungs.tell(row);
    }
    report
}

/// The failure of a rung that never told its row makes the gate red, and only on the rung that can
/// have run then.
#[test]
fn what_failed_before_a_stop_is_the_row_of_its_rung() {
    let failed = |target: &str, case: Option<&str>| Failed {
        target: target.into(),
        case: case.map(Into::into),
    };
    let known = [
        (Step::Test, failed("unit", Some("adds"))),
        (Step::Test, failed("whole", Some("whole"))),
        (Step::Check, failed("later", None)),
    ];
    let mut report = rows(&[
        (Step::Lint, Status::Passed),
        (Step::Typecheck, Status::NoWork),
    ]);
    report.tell_failed(&known);
    assert!(report.is_red());
    assert_eq!(
        report.rungs[Step::Test].text,
        "✗ unit adds failed before the gate was stopped\n\
         ✗ whole failed before the gate was stopped\n"
    );
    assert_eq!(report.rungs[Step::Check].status, Status::NotRun);
    let report = report.refused(fault("the gate was stopped at its memory limit"));
    assert_eq!(report.exit(), 1);
    // The rung may have told that it could not run to its end. It keeps what it told.
    let mut report = rows(&[
        (Step::Lint, Status::Passed),
        (Step::Typecheck, Status::Passed),
    ]);
    let (lost, told) = (Status::CouldNotRun, json!({"cases": 2}));
    report.rungs.tell(Row::new(
        Step::Test,
        lost,
        Duration::from_secs(1),
        Some(told),
        "lost\n".into(),
    ));
    report.tell_failed(&known[..1]);
    let row = &report.rungs[Step::Test];
    assert_eq!((row.status, row.elapsed_ms), (Status::Failed, Some(1000)));
    assert_eq!(
        row.text,
        "lost\n✗ unit adds failed before the gate was stopped\n"
    );
    let failed = json!([{"target": "unit", "case": "adds"}]);
    assert_eq!(
        row.details,
        Some(json!({"cases": 2, "failed_before_stop": failed}))
    );
    // Nothing is known of a rung whose earlier ones have no end.
    let mut report = rows(&[(Step::Lint, Status::Passed)]);
    report.tell_failed(&known);
    assert!(!report.is_red());
}

/// The one rule that a report being filled, a report read whole and an interrupt all go by.
#[test]
fn a_rung_stands_only_beside_rungs_that_let_it_start() {
    use Status::{CouldNotRun, Failed, Interrupted, NoWork, Passed};
    let next = |ended: &[(Step, Status)]| {
        let report = rows(ended);
        let mut steps = Step::ALL.into_iter().filter(|step| report.may_tell(*step));
        (steps.next(), steps.next())
    };
    assert_eq!(next(&[]), (Some(Step::Lint), None));
    for goes_on in [Passed, NoWork, CouldNotRun] {
        let after = next(&[(Step::Lint, goes_on)]);
        assert_eq!(after, (Some(Step::Typecheck), None), "{goes_on:?}");
    }
    for stops in [Failed, Interrupted] {
        assert_eq!(next(&[(Step::Lint, stops)]), (None, None), "{stops:?}");
    }
    let tests = Report {
        mode: "test".into(),
        ..rows(&[])
    };
    assert!(tests.may_tell(Step::Test) && !tests.may_tell(Step::Lint));
}

/// A red rung keeps its exit code whatever the later ones say, except an interrupt, which ends any
/// gate.
#[test]
fn a_gate_that_goes_on_runs_every_rung_after_a_red_one_and_stays_red() {
    use Status::{CouldNotRun, Failed, Interrupted, Passed};
    let after_lint = |typecheck: &[Status]| {
        let typecheck = typecheck.iter().map(|status| (Step::Typecheck, *status));
        let ended: Vec<_> = [(Step::Lint, Failed)]
            .into_iter()
            .chain(typecheck)
            .collect();
        Report {
            goes_on: true,
            ..rows(&ended)
        }
    };
    let red = after_lint(&[]);
    assert!(red.may_tell(Step::Typecheck) && !red.may_tell(Step::Test));
    assert!(!red.holds_together(), "three rungs are missing");
    for later in [Passed, Failed, CouldNotRun] {
        let report = after_lint(&[later]);
        assert!(report.may_tell(Step::Test), "{later:?}");
        assert_eq!(report.exit(), 1, "{later:?}");
    }
    let stopped = after_lint(&[Interrupted]);
    assert!(stopped.holds_together() && !stopped.may_tell(Step::Test));
    assert_eq!(stopped.exit(), 130);
    let whole = Report {
        goes_on: true,
        ..rows(&Step::ALL.map(|step| (step, Failed)))
    };
    assert!(whole.holds_together());
}

#[test]
fn a_report_holds_together_only_when_each_row_can_stand_beside_the_others() {
    use Status::{Failed, Passed};
    let passed = Step::ALL.map(|step| (step, Passed));
    assert!(rows(&passed).holds_together());
    let red = (Step::Typecheck, Failed);
    assert!(rows(&[passed[0], red]).holds_together());
    let after_red = rows(&[passed[0], red, passed[2]]);
    assert!(!after_red.holds_together(), "a row after a red one");
    let unsaid = rows(&[passed[0], passed[2], passed[3]]);
    assert!(!unsaid.holds_together(), "a row after one that is missing");
    let short = rows(&passed[..3]);
    assert!(
        !short.holds_together(),
        "a rung is missing and nothing says why"
    );
    let refused = short.refused(fault("why"));
    assert!(refused.holds_together());
    let mut misplaced = rows(&passed);
    misplaced.rungs[Step::Lint].step = Step::Check;
    assert!(!misplaced.holds_together(), "two rows of one name");
}

/// A note often holds the cause itself, and the gate prints the errors of its tests nowhere else.
#[test]
fn the_text_of_a_test_step_that_could_not_run_holds_the_notes_of_its_errors() {
    use fastgate_diag::codes::run as code;
    let fault = |cause: &str, note: &str| Diagnostic::error(&code::CANNOT_START, cause).note(note);
    let outcome = Outcome::new()
        .field("targets", json!([{"name": "api", "status": "not_run"}]))
        .exit(crate::frame::spec::Exit::CouldNotRun)
        .diagnostic(fault("the server did not start", "port 5432 is taken"))
        .diagnostic(fault("the image is gone", "docker pull postgres"));
    let row = Row::outcome(Step::Test, Ok(outcome), Duration::ZERO);
    let mut text = String::new();
    timing::rung(&mut text, &row);
    text.push_str(&row.text);
    for (cause, note) in [
        ("the server did not start", "  = note: port 5432 is taken\n"),
        ("the image is gone", "  = note: docker pull postgres\n"),
    ] {
        assert!(text.contains(cause) && text.contains(note), "{text}");
    }
}

/// What ran until a stop stands at the error that says it, and a gate that ended by itself says
/// nothing of it.
#[test]
fn only_a_stopped_gate_names_what_had_not_ended() {
    let ran = ["ran until the stop: web: a::hangs, for 14s".to_owned()];
    let mut stopped = rows(&[(Step::Lint, Status::Passed)]);
    stopped.interrupt_worker();
    let mut failed = rows(&[(Step::Lint, Status::Failed)]);
    failed.add([Diagnostic::error(
        &fastgate_diag::codes::queue::CANCELLED,
        "no",
    )]);
    for (report, notes) in [(&mut stopped, json!(ran)), (&mut failed, json!([]))] {
        report.name_running(&ran);
        assert_eq!(report.diagnostics[0]["notes"], notes);
    }
}
