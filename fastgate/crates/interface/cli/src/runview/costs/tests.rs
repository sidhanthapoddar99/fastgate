use super::*;
use fastgate_analytics::commands::{Waits, WhyRan};
use fastgate_base::trace::{ProcessRole, StageSpan};
use fastgate_run::verdict_cache::{NO_MATCH, NONE_HERE};
use serde_json::json;
use std::path::Path;

pub(super) fn origin(home: &Path) -> Origin {
    let located = fastgate_store::Located {
        path: home.join("home"),
        source: fastgate_store::Source::Variable,
    };
    Origin {
        home: Home::open(&located).expect("home"),
        project: ProjectId::explicit("p").expect("project"),
        root: home.to_owned(),
        commit: None,
        filter: None,
        args: Some(vec!["api".into()]),
        grant_bytes: Some(1 << 30),
        grant_threads: Some(8),
        threads_maximum: Some(8),
        widths: None,
        picked: vec!["api".into()],
        wide: None,
        leaves: Vec::new(),
        ended: Default::default(),
        saved: LastSave::default(),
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
        "cpu_ms": 250, "waiting_ms": 3, "others_wait_ms": 7, "peak_bytes": 9, "average_bytes": 6,
        "phases": {"build_ms": 60, "build_cpu_ms": null, "test_ms": 40, "lock_wait_ms": null},
        "cases": {"selected": 5, "passed": 2, "failed": 1, "not_run": 1, "unjudged": 1, "skipped": 0},
    })
}

/// The target `name` as the row of a test in a run of several kinds.
fn of_tests(name: &str) -> Value {
    let mut row = target(name, "passed");
    row["kind"] = json!("tests");
    row
}

/// A run of lint and tests that came to this.
fn several(lint: &str, tests: &str) -> Value {
    json!({"run_id": "r9", "lease": "r9", "kinds": [
        {"name": "lint", "status": lint, "elapsed_ms": 30, "write_bytes": 7},
        {"name": "tests", "status": tests, "elapsed_ms": 100},
    ]})
}

fn run(doc: &Value, stages: &Stages, exit: u8) -> Option<Command> {
    let dir = tempfile::tempdir().expect("temp");
    let whole = Duration::from_millis(200);
    of(origin(dir.path()), doc, (stages, whole, exit)).map(|costs| costs.command)
}

#[test]
fn a_report_gives_each_target_its_costs_and_the_parts_fill_the_whole_time() {
    let doc = json!({
        "run_id": "r1",
        "targets": [target("api", "passed"), {
            "name": "web", "status": "passed", "wall_ms": 0.0, "reused": {"origin": "r0", "passed": 4}
        }],
        "admission_waits": {"t": {"target": "api", "last": {"elapsed_ms": 9, "detail": "8 GiB is free", "reason": {"kind": "memory"}}}},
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
    assert_eq!(command.wait_reason.as_deref(), Some("8 GiB is free"));
    assert_eq!(command.wait_kind.as_deref(), Some("memory"));
    assert_eq!(command.args.as_deref(), Some(&["api".to_owned()][..]));
    assert_eq!(command.grant_bytes, Some(1 << 30));
    assert_eq!(command.grant_threads, Some(8));
    let [api] = command.targets.as_slice() else {
        panic!("a reused pass is no run: {:?}", command.targets);
    };
    assert_eq!(api.writes, Ok((4096, "io.stat".into())));
    assert_eq!((api.peak_bytes, api.average_bytes), (Some(9), Some(6)));
    let ms = Duration::from_millis;
    let waits = Waits {
        others: Some(ms(7)),
    };
    assert_eq!(api.waits, waits);
    assert_eq!(api.span, Some((ms(50), ms(150))), "on the report's clock");
    assert_eq!(api.cases.expect("cases").not_run, 2);
    assert_eq!(command.reused[0].origin, "r0");
}

/// A target's counter of the SSD holds nothing that went to memory, so each keeps both numbers.
#[test]
fn a_build_in_ram_keeps_what_it_wrote_there_and_one_on_the_ssd_why_it_did_not() {
    let placed = |name: &str, placement: &str, more: Value| {
        let mut row = target(name, "passed");
        row["build_placement"] = json!(placement);
        let more = more.as_object().expect("fields").clone();
        row.as_object_mut().expect("a target").extend(more);
        row
    };
    let mut reused = target("old", "passed");
    reused["reused"] = json!({"origin": "r0", "passed": 4});
    let mut stopped = placed("cut", "ram", json!({"ram_write_bytes": 7}));
    stopped["state"] = json!("stopped");
    let why = "ram.budget is full";
    let doc = json!({"run_id": "r", "targets": [
        placed("api", "ram", json!({"ram_write_bytes": 8192})),
        placed("web", "disk", json!({"ram_skipped": why})),
        placed("blind", "ram", json!({"ram_write_bytes": null})),
        stopped,
        reused,
    ]});
    let command = run(&doc, &stages(200, &[]), 0).expect("kept");
    let ram = command.targets.iter();
    let ram: Vec<_> = ram
        .map(|t| (&*t.target, t.ram_bytes, t.ram_skipped.as_deref()))
        .collect();
    assert_eq!(
        ram,
        [
            ("api", Some(8192), None),
            ("web", Some(0), Some(why)),
            ("blind", None, None),
            ("cut", None, None),
        ]
    );
    let told = command.written().told();
    assert_eq!(
        (told.ssd_bytes, told.ram_bytes),
        (Some(3 * 4096), Some(8192))
    );
    assert_eq!((told.unknown.ssd, told.unknown.ram), (1, 2));
    assert_eq!(told.reused_bytes, None, "the store works it out");
}

#[test]
fn what_a_report_does_not_know_stays_unknown_with_its_reason() {
    let mut blind = target("api", "passed");
    blind["write_bytes"] = Value::Null;
    blind["write_source"] = json!("unknown");
    blind["write_reason"] = json!("overlapped");
    blind["cpu_ms"] = Value::Null;
    blind["phases"] = Value::Null;
    blind["others_wait_ms"] = Value::Null;
    let mut waiting = target("web", "not_run");
    waiting["wall_ms"] = json!(0.0);
    let doc = json!({"run_id": "r", "targets": [blind, waiting]});
    let cut = TracePacket {
        omitted: true,
        ..TracePacket::default()
    };
    let stages = Stages::new(cut, 210.0, Duration::from_millis(200));
    let command = run(&doc, &stages, 3).expect("kept");
    let lost = "a worker's stages did not fit its report";
    assert_eq!(command.parts, Err(lost.into()));
    let [api, web] = command.targets.as_slice() else {
        panic!("{:?}", command.targets);
    };
    assert_eq!(api.writes, Err("overlapped".into()));
    assert!(api.cpu.is_err() && api.phases.is_err());
    assert_eq!(api.waits, Waits::default());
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
         "location": {"file": ".fastgate/boundaries/api.yaml", "line": 3, "column": 1, "key": "x"}},
    ]});
    let command = run(&broken, &stages, 2).expect("kept");
    let [failed] = command.failures.as_slice() else {
        panic!("{:?}", command.failures);
    };
    assert_eq!(failed.status, "not_run");
    assert_eq!(failed.cause.target, "run");
    assert_eq!(
        failed.cause.location.as_deref(),
        Some(".fastgate/boundaries/api.yaml:3:1")
    );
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
fn a_target_is_given_no_cause_but_its_own() {
    let left = |state: &str| {
        let mut row = target(state, "not_run");
        row["state"] = json!(state);
        row
    };
    let error = |owner: Option<&str>, cause: &str| {
        let mut error = json!({"severity": "error", "cause": cause, "location": null});
        if let Some(owner) = owner {
            error["target"] = json!(owner);
        }
        error
    };
    let doc = json!({
        "run_id": "r",
        "targets": [
            target("api", "failed"),
            target("silent", "failed"),
            target("unsaid", "not_run"),
            target("gone", "not_run"),
            left("not_started"),
            left("fail_fast_before_exec"),
            left("fail_fast_after_exec"),
            left("stopped"),
            left("unjudged"),
        ],
        "diagnostics": [
            // It names a package that shares its name with another target.
            error(Some("api"), "target `api`: no build (`silent` did not compile)"),
            error(Some("gone"), "`no-such-program` could not be executed"),
            error(None, "`fail_fast_after_exec`: cancelled after payload exec"),
            error(None, "`unjudged`: the report was refused"),
        ],
    });
    let failures = run(&doc, &stages(200, &[]), 1).expect("kept").failures;
    let shown: Vec<_> = failures
        .iter()
        .map(|f| (f.cause.target.as_str(), f.cause.lines[0].as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("api", "target `api`: no build (`silent` did not compile)"),
            ("silent", "failed"),
            ("gone", "`no-such-program` could not be executed"),
            ("unjudged", "`unjudged`: the report was refused"),
        ]
    );
}

#[test]
fn every_error_of_a_run_of_one_target_is_its_own() {
    let doc = json!({
        "run_id": "r",
        "targets": [target("gone", "not_run")],
        "diagnostics": [{"severity": "error", "cause": "`x` could not be executed"}],
    });
    let failures = run(&doc, &stages(200, &[]), 3).expect("kept").failures;
    assert_eq!(failures[0].cause.target, "gone");
}

#[test]
fn a_failed_build_is_kept_in_the_tools_words() {
    let failure = |cause: &str| {
        let error = json!({
            "severity": "error", "cause": cause, "target": "api", "location": null,
            "tool_error": "error[E0308]: mismatched types",
        });
        let doc =
            json!({"run_id": "r", "targets": [target("api", "failed")], "diagnostics": [error]});
        run(&doc, &stages(200, &[]), 1).expect("kept").failures
    };
    let alone = failure("target `api`: no build: error[E0308]: mismatched types");
    assert_eq!(alone[0].cause.lines, ["error[E0308]: mismatched types"]);
    let grouped = failure("target `api`: no build (`api` did not compile): error[E0308]");
    assert_eq!(alone[0].cause, grouped[0].cause);
}

#[test]
fn a_run_of_several_kinds_is_one_command_with_each_kind_beside_its_tests() {
    let dir = tempfile::tempdir().expect("temp");
    let mut doc = several("failed", "passed");
    doc["targets"] = json!([
        {"name": "rust", "kind": "lint", "status": "passed", "findings": []},
        {"name": "web", "kind": "lint", "status": "failed", "findings": [
            {"file": "a.ts", "line": 4, "column": null, "rule": "no-unused", "message": "unused x"},
        ]},
        of_tests("api"),
    ]);
    doc["failures"] = json!([{
        "target": "web", "case": "no-unused", "status": "failed", "why": null, "duration_ms": null,
        "location": "a.ts:4", "cause": ["unused x"], "cause_cut": false, "same_cause": [],
        "same_cause_count": 0, "rerun": "fastgate run web", "log": "",
    }]);
    let ended = (&stages(200, &[]), Duration::from_millis(200), 1);
    let costs = of(origin(dir.path()), &doc, ended).expect("kept");
    let command = costs.command;
    assert_eq!(
        (command.id.as_str(), command.command.as_str()),
        ("r9", "run")
    );
    let targets: Vec<_> = command
        .targets
        .iter()
        .map(|t| (t.kind.as_str(), &*t.target))
        .collect();
    assert_eq!(targets, [("test", "api"), ("lint", "lint")]);
    assert_eq!(command.targets[1].writes, Ok((7, "getrusage".into())));
    let [finding] = command.failures.as_slice() else {
        panic!("{:?}", command.failures);
    };
    assert_eq!(finding.cause.lines, ["unused x (no-unused)"]);
    assert_eq!(finding.cause.location.as_deref(), Some("a.ts:4"));
}

#[test]
fn a_run_that_was_stopped_says_what_it_does_not_know() {
    let spans = [("queue_admission", None, 10.0, 60.0)];
    let silent = run(&json!({}), &stages(200, &spans), 130).expect("kept");
    assert_eq!(
        silent.parts.expect_err("nothing reported its stages"),
        "it was stopped before it reported what it did"
    );
    let [stopped] = silent.targets.as_slice() else {
        panic!("{:?}", silent.targets);
    };
    assert_eq!(
        (stopped.target.as_str(), stopped.status.as_str()),
        ("api", "interrupted")
    );
    assert_eq!(stopped.wall, Duration::from_millis(150));
    assert!(stopped.writes.is_err() && stopped.cpu.is_err() && stopped.phases.is_err());
    // One that could report keeps its own numbers.
    let told = json!({"targets": [target("api", "interrupted")]});
    let told = run(&told, &stages(200, &spans), 130).expect("kept");
    assert!(told.parts.is_ok());
    assert_eq!(told.targets.len(), 1);
}

#[test]
fn a_stopped_run_keeps_what_was_asked_its_cases_and_the_files_that_changed() {
    use crate::runview::record::{History, Pending};
    use crate::runview::settle::Leaves;
    use fastgate_run::session::{Report, TargetReport};
    use fastgate_run::verdict::{CaseStatus, Judged, TargetStatus};
    use fastgate_run::{CaseId, CaseResult, Reported};
    let dir = tempfile::tempdir().expect("temp");
    let origin = origin(dir.path());
    let (home, project) = (origin.home.clone(), origin.project.clone());
    let mut target = TargetReport::unmeasured("api", TargetStatus::NotRun, "/l".into(), "a test");
    target.cases.push(Judged {
        case_key: Some("k".into()),
        result: CaseResult::new(CaseId("a".into()), Reported::Failed, None),
        status: CaseStatus::Failed,
        why: None,
    });
    let report = Report {
        targets: vec![target],
        ..Report::default()
    };
    let history = History {
        home: home.clone(),
        project,
        root: dir.path().to_owned(),
        rows: vec![Pending::from_report(
            "r-1",
            None,
            std::time::SystemTime::now(),
            &report,
        )],
    };
    let mut row = self::target("api", "not_run");
    row["proof"] = json!({"build": "alone"});
    let doc = json!({"run_id": "r-1", "targets": [row]});
    let stages = stages(200, &[(LANE_WAIT, None, 10.0, 60.0)]);
    let whole = Duration::from_millis(200);
    let mut costs = of(origin, &doc, (&stages, whole, 130)).expect("costs");
    costs.tracked = Some(Default::default());
    let leaves = Leaves {
        history: Some(history.after(130)),
        costs: Some(costs),
        ..Leaves::default()
    };
    leaves.settle(130);
    let reader = fastgate_analytics::timings::open_reader(&home).expect("reader");
    let reader = reader.expect("a store");
    let kept = commands::records(&reader, "r-1")
        .expect("read")
        .expect("kept");
    assert_eq!(kept.cases.len(), 1);
    assert_eq!((kept.cases[0].cases.len(), kept.cases[0].whole), (1, false));
    assert_eq!(kept.records.proofs[0].build.as_deref(), Some("alone"));
    assert_eq!(
        kept.records.shared_folder_wait,
        Some(Duration::from_millis(50))
    );
    let changed = kept.records.changed.expect("git answered");
    assert_eq!(changed.count, 0);
    let runs = fastgate_analytics::timings::recent_runs(&reader, 10);
    assert!(runs.expect("runs").is_empty(), "no time of a stopped run");
}

#[test]
fn a_target_that_was_stopped_at_work_is_not_one_that_never_started() {
    let left = |name: &str, state: &str, wall_ms: f64| {
        json!({
            "name": name, "status": "not_run", "state": state, "wall_ms": wall_ms, "log": null,
            "write_bytes": null, "write_reason": "no verified execution", "cases": null,
        })
    };
    let doc = json!({
        "run_id": "r",
        "targets": [target("api", "passed"), left("web", "stopped", 140.0), left("late", "not_started", 0.0)],
    });
    let spans = [("queue_admission", None, 10.0, 60.0)];
    let kept = run(&doc, &stages(200, &spans), 130).expect("kept");
    assert_eq!(
        kept.parts.expect_err("web's part of it is not known"),
        "it was stopped before it reported what it did"
    );
    let [api, web, late] = kept.targets.as_slice() else {
        panic!("{:?}", kept.targets);
    };
    assert!(api.writes.is_ok() && api.status == "passed");
    assert_eq!(
        (web.status.as_str(), web.wall),
        ("interrupted", Duration::from_millis(140))
    );
    for why in [
        web.writes.as_ref().err(),
        web.cpu.as_ref().err(),
        web.phases.as_ref().err(),
    ] {
        assert_eq!(
            why.map(String::as_str),
            Some("it was stopped before it reported what it did")
        );
    }
    assert_eq!(
        (late.status.as_str(), late.wall),
        ("not_run", Duration::ZERO)
    );
    assert_eq!(
        late.writes.as_ref().expect_err("nothing ran"),
        "it never started"
    );

    // Another target's failure stopped it: the run itself came to its end, so its parts are known.
    let doc = json!({
        "run_id": "r",
        "targets": [target("api", "failed"), left("web", "fail_fast_after_exec", 140.0)],
    });
    let kept = run(&doc, &stages(200, &spans), 1).expect("kept");
    assert!(kept.parts.is_ok());
    assert_eq!(kept.targets[1].status, "interrupted");
}

#[test]
fn the_code_of_a_run_that_ended_early_is_its_first_errors_not_a_warnings() {
    let dir = tempfile::tempdir().expect("temp");
    let origin = origin(dir.path());
    let doc = json!({"diagnostics": [
        {"severity": "warning", "code": "FG1111"},
        {"severity": "error", "code": "FG2222"},
    ]});
    let whole = Duration::from_millis(200);
    let costs = of(origin, &doc, (&stages(200, &[]), whole, 3));
    assert_eq!(
        costs.and_then(|costs| costs.code).as_deref(),
        Some("FG2222")
    );
}

/// A test target's report carries its verdict's word, which the store keeps and every view reads.
#[test]
fn a_targets_verdict_word_is_the_stores_word() {
    use fastgate_analytics::outcome;
    use fastgate_run::TargetStatus;
    for (status, word) in [
        (TargetStatus::Passed, outcome::PASSED),
        (TargetStatus::Failed, outcome::FAILED),
        (TargetStatus::NotRun, outcome::NOT_RUN),
        (TargetStatus::NoTests, outcome::NO_TESTS),
    ] {
        assert_eq!(status.name(), word);
        assert_eq!(serde_json::to_value(status).expect("a word"), json!(word));
    }
}

/// What is kept of why the target that `target` describes ran, in a run with this filter.
fn why_ran(target: &Value, filter: Option<&str>) -> Option<WhyRan> {
    let dir = tempfile::tempdir().expect("temp");
    let origin = Origin {
        filter: filter.map(str::to_owned),
        ..origin(dir.path())
    };
    let doc = json!({"targets": [target]});
    let whole = Duration::from_millis(200);
    let costs = of(origin, &doc, (&stages(200, &[]), whole, 0));
    costs.expect("costs").command.targets[0].why_ran.clone()
}

fn cached(cache: &Value) -> Value {
    let mut target = target("api", "passed");
    target["cache"] = cache.clone();
    target
}

#[test]
fn a_target_keeps_why_no_pass_answered_for_it() {
    let why = |cache: &Value| why_ran(&cached(cache), None);
    let reason = |why: &str, changed: &[&str], name: Option<&str>| {
        Some(WhyRan {
            why: why.into(),
            changed: changed.iter().map(|part| (*part).to_owned()).collect(),
            name: name.map(str::to_owned),
        })
    };
    let missed = |more: &str| format!("{NO_MATCH}{more}. a verified pass was stored");
    let changed = json!({"state": "fresh", "changed": ["environment", "files"],
        "why": missed(" (changed: files; environment variables changed: LANG, PATH)"),
        "changed_environment": ["LANG", "PATH"]});
    let both = ["environment", "files"];
    assert_eq!(why(&changed), reason("changed", &both, Some("LANG")));
    let ignored = json!({"origin": "r0", "partial": false,
        "paths": [{"path": "gen/a.rs", "change": "changed"}]});
    let file = json!({"state": "fresh", "changed": ["files"], "why": missed(" (changed: files)"),
        "changed_ignored": ignored});
    assert_eq!(why(&file), reason("changed", &["files"], Some("gen/a.rs")));
    let tools = json!({"state": "fresh", "changed": ["tools"], "why": missed(" (changed: tools)"),
        "changed_ignored": ignored});
    assert_eq!(why(&tools), reason("changed", &["tools"], None));
    let nothing = json!({"state": "fresh", "why": missed("")});
    assert_eq!(why(&nothing), reason("no_pass", &[], None));
    let first = json!({"state": "fresh", "why": missed(&format!(" ({NONE_HERE})"))});
    assert_eq!(why(&first), reason("first", &[], None));
    let elsewhere = json!({"state": "fresh", "changed": ["files"], "compared_with": "/w/slot-3",
        "why": missed(" (elsewhere)")});
    assert_eq!(why(&elsewhere), reason("first", &["files"], None));
    // The parts that differ from the last run are no reason when a pass was there.
    let refused = json!({"state": "fresh", "changed": ["files"],
        "why": "the matching pass was not used: `a` changed. a verified pass was stored"});
    let said = "the matching pass was not used: `a` changed";
    assert_eq!(why(&refused), reason("refused", &[], Some(said)));
    let long = json!({"state": "fresh", "why": "ä".repeat(300)});
    let kept = why(&long).and_then(|why| why.name).expect("a reason");
    assert_eq!(kept, format!("{}…", "ä".repeat(160)));
    let checked = json!({"state": "sampled", "why": "a fresh run was selected"});
    assert_eq!(why(&checked), reason("checked", &[], None));
    assert_eq!(why(&json!(null)), None, "the report does not say");
}

#[test]
fn a_filtered_target_that_ran_keeps_its_reason_and_one_that_never_started_keeps_none() {
    let mut target = cached(&json!({"state": "fresh", "why": "a rule"}));
    let whole = why_ran(&target, None);
    assert!(whole.is_some());
    assert_eq!(why_ran(&target, Some("login")), whole);
    target["wall_ms"] = json!(0.0);
    for filter in [None, Some("login")] {
        assert_eq!(why_ran(&target, filter), None, "it never started");
    }
}

#[test]
fn a_target_of_parts_keeps_the_reason_its_parts_share() {
    let part = |ms: f64, changed: &[&str]| {
        json!({"name": "p", "wall_ms": ms, "cache": {"state": "fresh", "changed": changed,
            "why": format!("{NO_MATCH} (changed)")}})
    };
    let of = |parts: &[Value]| {
        let mut target = target("api", "passed");
        target["parts"] = json!(parts);
        why_ran(&target, None)
    };
    let reused = json!({"name": "q", "wall_ms": 0.0, "reused": {"origin": "r0", "passed": 1},
        "cache": {"state": "reused", "why": "it matches"}});
    let both = [
        part(9.0, &["tools"]),
        reused,
        part(9.0, &["files", "tools"]),
    ];
    let why = of(&both).expect("a reason");
    assert_eq!(
        (why.why.as_str(), why.changed),
        ("changed", vec!["files".to_owned(), "tools".to_owned()])
    );
    let why = of(&[part(9.0, &["tools"]), part(0.0, &[]), part(9.0, &[])]);
    assert_eq!(why, Some(WhyRan::new(WhyRan::PARTS)));
    let silent = json!({"name": "p", "wall_ms": 9.0});
    assert_eq!(of(&[part(9.0, &["tools"]), silent]), None);
}

#[test]
fn a_run_of_several_kinds_names_the_checks_beside_its_tests() {
    let dir = tempfile::tempdir().expect("temp");
    let changed = json!({"state": "fresh", "why": "there is no matching verified pass: its files changed", "changed": ["files"]});
    let mut doc = several("passed", "passed");
    doc["targets"] = json!([
        {"name": "py", "kind": "lint", "status": "passed", "wall_ms": 40, "cache": changed},
        {"name": "web", "kind": "lint", "status": "passed", "wall_ms": 7,
         "reused": {"origin": "r1"}, "cache": {"state": "reused"}},
        {"name": "sh", "kind": "lint", "status": "not_run", "wall_ms": 0, "cache": changed},
        {"name": "terms", "kind": "lint", "status": "failed", "wall_ms": 12.5},
        {"name": "spell", "kind": "lint", "status": "passed", "wall_ms": 0.0,
         "reused": {"origin": "r1"}},
        of_tests("api"),
    ]);
    let ended = (&stages(200, &[]), Duration::from_millis(200), 0);
    let costs = of(origin(dir.path()), &doc, ended);
    let units = costs.expect("kept").command.units;
    let told: Vec<_> = (units.iter())
        .map(|u| {
            let ms = u.time.map(|time| time.as_secs_f64() * 1000.0);
            let why = u.why_ran.as_ref().map(ToString::to_string);
            (u.unit.as_str(), u.status.as_str(), u.reused, ms, why)
        })
        .collect();
    let why = Some("changed: files".to_owned());
    let known = [
        ("py", "passed", false, Some(40.0), why),
        ("web", "passed", true, None, None),
        ("sh", "not_run", false, None, None),
        ("terms", "failed", false, Some(12.5), None),
        ("spell", "passed", true, None, None),
    ];
    assert_eq!(told, known);
    assert!(units.iter().all(|u| u.step == "lint"), "{units:?}");
}

/// The last queue observation is timed from startup. Only the measured wait belongs
/// in the result, including when setup took longer than a short wait.
fn after_queue(ms: u64, kind: &str) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let mut doc = json!({"run_id": "r1", "targets": [target("api", "passed")]});
    doc["admission_waits"] = json!({"l": {"last": {
        "elapsed_ms": ms + 20_000, "reason": {"kind": kind}
    }}});
    let whole = ms + 20_100;
    let stage = ("queue_admission", None, 20_010.0, 20_010.0 + ms as f64);
    let spans = stages(whole, &[stage]);
    let ended = (&spans, Duration::from_millis(whole), 0);
    let costs = of(origin(dir.path()), &doc, ended).unwrap();
    let mut report = json!({"command": "run"});
    costs.describe(&mut report);
    report
}

/// 100 s, of them 10 in line, and then 4 threads for 30 s and 12 for 60 s: 840 thread-seconds, which
/// are 9.3 threads on average. The entries come on the boot clock, as the lease notes them.
#[test]
fn a_report_says_how_many_threads_the_run_used_and_was_allowed_on_average() {
    let dir = tempfile::tempdir().unwrap();
    let mut api = target("api", "passed");
    (api["wall_ms"], api["cpu_ms"]) = (json!(80_000.0), json!(160_000));
    let doc = json!({"run_id": "r1", "targets": [api]});
    let spans = stages(
        100_000,
        &[
            ("queue_admission", None, 10.0, 10_010.0),
            ("test_run", Some("api"), 15_010.0, 95_010.0),
        ],
    );
    let whole = Duration::from_secs(100);
    let describe = |widths: Option<Widths>| {
        let origin = Origin {
            widths,
            ..origin(dir.path())
        };
        let mut report = json!({});
        let costs = of(origin, &doc, (&spans, whole, 0));
        costs.expect("kept").describe(&mut report);
        report
    };
    let began = fastgate_base::time::boot_ms().saturating_sub(100_000);
    let entry = |kind: &str, after: u64, threads: u32| {
        json!({
            "kind": kind, "at_ms": began + after, "threads": threads,
            "memory_bytes": 1, "queue_saw": null,
        })
    };
    let entries = [
        entry("waited", 0, 0),
        entry("started", 10_000, 4),
        entry("changed", 40_000, 12),
    ];
    let widths = json!({"entries": entries, "left_out": 0});
    let widths = serde_json::from_value(widths).expect("its widths");
    let grown = describe(Some(widths));
    assert_eq!(grown["threads_used"], 1.78, "{grown}");
    let allowed = grown["threads_allowed"].as_f64().expect("known");
    // The command's begin is worked out again, some milliseconds later.
    assert!((allowed - 840.0 / 90.0).abs() < 0.1, "{grown}");
    // It had more than the 8 that are its maximum, because it borrowed the reserve.
    assert_eq!(grown["threads_maximum"], 12, "{grown}");

    let untold = describe(None);
    assert_eq!(untold["threads_used"], 1.78, "{untold}");
    assert_eq!(untold["threads_allowed"], Value::Null, "{untold}");
    assert_eq!(untold["threads_maximum"], Value::Null, "{untold}");
}

/// The faults that the times of a command can show, each from what the command itself recorded.
#[test]
fn the_faults_of_fastgate_come_from_the_waits_the_widths_and_the_stages_of_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let look = |at: u64| {
        json!({"elapsed_ms": at, "reason": {
            "kind": "floor", "need": 4, "floor": 2, "machine_available": 9, "charged": 5,
        }})
    };
    let samples: Vec<_> = (0..=25).map(|n| look(n * 3_000)).collect();
    let doc = json!({
        "run_id": "r1", "targets": [target("api", "passed")],
        "admission_waits": {"l": {"samples": samples, "last": look(75_000), "omitted_samples": 0}},
    });
    let began = fastgate_base::time::boot_ms().saturating_sub(200_000);
    let entry = |kind: &str, after: u64| {
        json!({
            "kind": kind, "at_ms": began + after, "threads": 4, "memory_bytes": 1,
            "queue_saw": {"granted": 0.0, "busy": 0.0, "starting": 0.0, "others": 1.0},
        })
    };
    let widths = json!({
        "entries": [entry("waited", 0), entry("started", 75_000)], "left_out": 0,
        "few_threads": [{
            "from_ms": began + 136_000, "until_ms": began + 199_000, "threads": 4, "most": 16,
            "idle": 12.0, "free_bytes": 8, "test_bytes": 1,
        }],
    });
    let origin = Origin {
        widths: serde_json::from_value(widths).expect("its widths"),
        ..origin(dir.path())
    };
    let spans = stages(
        200_000,
        &[
            ("queue_admission", None, 10.0, 75_010.0),
            ("cache_decide_all", None, 75_010.0, 135_010.0),
            ("test_run", Some("api"), 135_010.0, 200_010.0),
        ],
    );
    let whole = Duration::from_secs(200);
    let costs = of(origin, &doc, (&spans, whole, 0)).expect("kept");
    let titles: Vec<_> = costs.faults.iter().map(|found| &found.title).collect();
    let expected = [
        "A run waited 1m15s for memory while no other run was live",
        "A run had 4 of 16 threads for 1m03s although cores and memory for more were free",
        "fastgate's own work took 1m00s of a run of 3m20s",
    ];
    assert_eq!(titles, expected);
}

/// The kept runs of the version before did the same tests in half a minute less.
#[test]
fn a_command_whose_tests_got_slower_with_the_update_shows_it_by_the_kept_runs() {
    let dir = tempfile::tempdir().unwrap();
    let mut api = target("api", "passed");
    api["phases"]["test_ms"] = json!(60_000);
    api["proof"] = json!({
        "work": "0000000000000001", "evidence": "0000000000000002", "checked": "stored",
    });
    let doc = json!({"run_id": "r1", "targets": [api]});
    let end = || {
        let entry = json!({
            "kind": "started", "at_ms": 0, "threads": 4, "memory_bytes": 1,
            "queue_saw": {"granted": 0.0, "busy": 0.0, "starting": 0.0, "others": 0.5},
        });
        let widths = json!({"entries": [entry], "left_out": 0});
        let origin = Origin {
            widths: serde_json::from_value(widths).expect("its widths"),
            ..origin(dir.path())
        };
        let spans = stages(100_000, &[("test_run", Some("api"), 20_010.0, 80_010.0)]);
        let whole = Duration::from_secs(100);
        of(origin, &doc, (&spans, whole, 0)).expect("kept")
    };
    let now = end();
    assert!(now.faults.is_empty(), "no run is kept yet");
    let mut store = fastgate_analytics::Store::open(&now.origin.home).expect("a store");
    for n in 1..=7 {
        let mut kept = now.command.clone();
        (kept.id, kept.short_id) = (format!("before-{n}"), None);
        kept.started_ms -= n * 1_000;
        if n > 2 {
            kept.fastgate = "0.0.1".into();
            kept.whole = Duration::from_secs(70);
            let phases = kept.targets[0].phases.as_mut().expect("phases");
            phases.test = Some(Duration::from_secs(30));
        }
        let ended = fastgate_analytics::commands::Ended {
            command: Some(&kept),
            records: Some(&now.records),
            ..Default::default()
        };
        fastgate_analytics::commands::record_ended(&mut store, ended).expect("kept");
    }
    let found = end().faults;
    let [found] = &found[..] else {
        panic!("one fault: {found:?}")
    };
    let title = format!(
        "The tests of a check took 1m00s with fastgate {} and 30s with 0.0.1 on the same files",
        crate::version::shown()
    );
    assert_eq!(found.title, title);
}

#[test]
fn long_admission_waits_reach_the_agent_and_the_log() {
    use crate::frame::events::{agent_end, report_text};
    for (kind, why) in [
        ("floor", "for memory"),
        ("narrow", "for threads"),
        ("lane", "for a build folder"),
        ("behind-starved", "in line"),
        ("unknown", "in line"),
    ] {
        let expected = format!("waited 1m35s {why}");
        let run = after_queue(95_816, kind);
        let mut printed = crate::frame::emit::Printed::new(0, String::new(), String::new());
        agent_end(&mut printed, &run, 30, None);
        for text in [printed.stdout, report_text(&run)] {
            assert_eq!(text.lines().filter(|l| *l == expected).count(), 1, "{text}");
        }
    }
    let short = after_queue(4_999, "memory");
    assert!(short.get("queue_wait").is_none());
    assert!(!report_text(&short).contains("waited"));
}

#[test]
fn only_a_single_folder_change_identifies_the_cause_of_a_path_miss() {
    let folder = std::env::temp_dir();
    let path = folder.to_str().unwrap();
    let mut target = json!({"cache": {
        "why": NO_MATCH, "state": "fresh", "changed": ["environment"],
        "changed_environment": ["PATH"], "changed_search_path": {"added": [path]}
    }});
    let name = |target: &serde_json::Value| why_ran::of(target).unwrap().name.unwrap();
    assert_eq!(name(&target), format!("PATH folder {path}"));
    target["cache"]["changed_search_path"] = json!({"removed": [path]});
    assert_eq!(name(&target), format!("PATH folder {path}"));
    target["cache"]["changed_environment"] = json!(["PATH", "USER"]);
    assert_eq!(name(&target), "PATH");
    target["cache"]["changed_environment"] = json!(["PATH"]);
    target["cache"]["changed_search_path"] = json!({"moved": [path]});
    assert_eq!(name(&target), "PATH");
}

#[test]
fn recipe_cache_days_count_only_steps_with_placement_and_leave_missing_bytes_unknown() {
    let doc = json!({"ram_cache": {
        "rust":{"output_admitted_bytes": 123},
        "recipes":[{"name":"cold","placement":"disk"},{"name":"warm","placement":"ram","write_bytes":4096},{"name":"unknown","placement":"ram"}]
    }});
    let got = super::recipe_totals(&doc);
    assert_eq!(
        (got.in_ram, got.on_disk, got.ram_bytes, got.unknown),
        (2, 1, 4096, 1)
    );
    assert_eq!(super::recipe_totals(&json!({})), Default::default());
}
