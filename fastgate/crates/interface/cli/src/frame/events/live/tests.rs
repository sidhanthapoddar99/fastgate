use super::view::{board, selected, summary, waited};
use crate::frame::events::seen::LongTest;
use crate::runview::failures::Failure;
use crate::runview::model::{Model, Planned};
use fastgate_base::progress::State;
use fastgate_status::wait::{Holder, QueueWait};
use fastgate_tui::run::{self, Line};
use fastgate_tui::{Scheme, Theme};
use serde_json::{Value, json};
use std::time::{Duration, Instant};

fn text(lines: &[Line<'_>]) -> String {
    run::plain(lines)
}

fn theme() -> Theme {
    Theme::exact(Scheme::Violet)
}

fn planned(name: &str, median_s: Option<u64>, cases: Option<usize>) -> Planned {
    Planned {
        name: name.into(),
        filter: None,
        median: median_s.map(Duration::from_secs),
        cases,
        needs: Vec::new(),
    }
}

fn failure() -> Failure {
    serde_json::from_value(json!({
        "target": "api",
        "case": "grants::denies_expired",
        "status": "failed",
        "why": "failed",
        "duration_ms": 12.0,
        "location": "src/grants.rs:88",
        "cause": ["left 3, right 4"],
        "cause_cut": false,
        "same_cause": [],
        "same_cause_count": 0,
        "rerun": "fastgate run api --case 'grants::denies_expired'",
        "log": "/tmp/api.log",
    }))
    .expect("a failure")
}

#[test]
fn the_phases_say_what_was_selected_and_how_long_the_run_waited() {
    let t = theme();
    let lines = [
        run::phase(
            &selected(
                3,
                Duration::from_millis(120),
                "for the changes since HEAD~1",
            ),
            120,
            &t,
        ),
        run::phase(&waited(Duration::from_secs(35)), 120, &t),
    ];
    assert_eq!(
        text(&lines),
        "Selected 3 checks in 120ms · for the changes since HEAD~1\nWaited 35s for the queue\n"
    );
}

#[test]
fn the_board_draws_the_models_numbers_and_says_unknown_without_history() {
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    let mut model = Model::new(
        t0,
        vec![
            planned("api", Some(60), Some(10)),
            planned("web", None, None),
            planned("docs", Some(5), Some(1)),
        ],
    );
    model.start("api", at(0));
    for _ in 0..4 {
        model.case("api", false, at(10));
    }
    model.case("api", true, at(20));
    model.start("web", at(5));
    let first = failure();
    let lines = run::board(
        &board(&model.snapshot(at(20)), Some(&first)),
        0,
        120,
        24,
        &theme(),
    );
    assert_eq!(
        text(&lines),
        "⠋ Running 0/3 checks · 5 cases · 1 failed · 20s · time left unknown\n\
         \x20 api ━━━━━━━━━━━━━━━─────────────── 5/10 · 1 failed · 20s · ~40s left\n\
         \x20 web ────────────────────────────── building · 15s · left unknown\n\
         ✗ api grants::denies_expired src/grants.rs:88 left 3, right 4\n"
    );
    model.end("api", State::Failed, at(30));
    let snap = model.snapshot(at(30));
    assert_eq!(snap.targets_ended, 1);
    let lines = run::board(&board(&snap, None), 0, 120, 24, &theme());
    assert!(
        text(&lines).starts_with("⠋ Running 1/3 checks"),
        "{}",
        text(&lines)
    );
    assert!(
        !text(&lines).contains(" api "),
        "an ended target's bar goes"
    );
}

#[test]
fn a_unit_of_a_gate_has_a_line_with_its_time_and_leaves_the_tests_their_numbers() {
    let t0 = Instant::now();
    let at = |s: u64| t0 + Duration::from_secs(s);
    let drawn = |tests: Vec<Planned>| {
        let mut model = Model::new(t0, tests);
        model.unit("lint", "clippy");
        model.unit("lint", "ruff");
        model.start("clippy", at(8));
        text(&run::board(
            &board(&model.snapshot(at(20)), None),
            0,
            120,
            24,
            &theme(),
        ))
    };
    assert_eq!(
        drawn(vec![planned("api", Some(60), Some(10))]),
        "⠋ Running 0/1 check · 0/10 cases · 20s · time left unknown\n\
         \x20 lint clippy ────────────────────────────── 12s\n"
    );
    assert_eq!(
        drawn(Vec::new()),
        "⠋ Running the checks · 20s · time left unknown\n\
         \x20 lint clippy ────────────────────────────── 12s\n"
    );
}

#[test]
fn a_queued_run_shows_its_place_its_needs_and_who_holds_the_machine() {
    let t0 = Instant::now();
    let mut model = Model::new(t0, vec![planned("api", Some(60), Some(10))]);
    model.waiting(
        Some(QueueWait {
            service_bytes: 0,
            place: 2,
            waiting: 3,
            threads: 4,
            memory: 6 << 30,
            why: "it needs 4 threads; 0 are free".into(),
            start_ms: Some(35_000),
            holders: vec![Holder {
                project: "harbor".into(),
                target: "web".into(),
                threads: 8,
                memory: 1 << 30,
                running_ms: 142_000,
                usual_ms: None,
            }],
        }),
        t0,
    );
    let lines = run::board(&board(&model.snapshot(t0), None), 1, 120, 24, &theme());
    assert_eq!(
        text(&lines),
        "⠙ Waiting for the queue: 2nd of 3 · needs 4 cores and 6.0 GiB · ~35s · it needs 4 threads; 0 are free\n\
         \x20 behind harbor web 2m22s of unknown\n"
    );
    let starting = Model::new(t0, vec![planned("api", None, None)]);
    let lines = run::board(&board(&starting.snapshot(t0), None), 0, 120, 24, &theme());
    assert_eq!(
        text(&lines),
        "⠋ Starting 1 check · 0 cases · 0ms · time left unknown\n"
    );
}

fn settled(state: &str, failed: bool) -> Value {
    let failures = if failed {
        vec![serde_json::to_value(failure()).expect("a failure")]
    } else {
        Vec::new()
    };
    json!({
        "verdict": {
            "state": state,
            "reason": "",
            "targets": {"selected": 4, "passed": if failed { 2 } else { 3 }, "failed": usize::from(failed), "not_run": 1, "no_tests": 0},
            "elapsed_ms": 102_400,
            "first_failure": failures.first(),
        },
        "next_action": if failed { json!({"kind": "fix", "location": "src/grants.rs:88"}) } else { Value::Null },
        "targets": [
            {"name": "api", "status": if failed { "failed" } else { "passed" }, "wall_ms": 62_000.0,
             "cases": {"selected": 600, "passed": 599, "failed": usize::from(failed)}, "log": "/tmp/api.log"},
            {"name": "web", "status": "passed", "wall_ms": 41_000.0, "cases": {"selected": 400, "failed": 0}},
            {"name": "docs", "status": "passed", "wall_ms": 0.0, "cases": {"selected": 3, "failed": 0}},
        ],
        "stopped": {"untouched_targets": ["parity"]},
        "cases": {"selected": 1003, "failed": usize::from(failed)},
        "failures": failures,
        "effective_width": 1.4,
        "threads_used": 1.4,
        "threads_allowed": 32.0,
        "threads_maximum": 32,
        "widths": {"left_out": 0, "entries": [
            {"kind": "started", "at_ms": 0, "threads": 32, "memory_bytes": 1, "queue_saw": null},
        ]},
        "waiting_share": 0.35,
        "width": 32,
    })
}

#[test]
fn the_summary_marks_each_target_and_ends_with_the_verdict_next_and_the_log() {
    let red = summary(&settled("red", true), Some("/tmp/r/run.log"));
    assert_eq!(
        text(&run::summary(&red, 120, &theme())),
        " ✗ api    600 cases, 1 failed · 1m02s\n\
         \x20    grants::denies_expired src/grants.rs:88 left 3, right 4\n\
         \x20✓ web    400 cases · 41s\n\
         \x20✓ docs   3 cases\n\
         \x20! parity not run\n\
         Failed 1 of 4 checks in 1m42s · 1,003 cases, 1 failed · 1 not run · threads 32 of 32, 4% used · idle 35% of the time\n\
         next: fix src/grants.rs:88\n\
         log: /tmp/r/run.log\n"
    );
    let mut left = settled("red", true);
    let wait = |ms: u64| json!({"waited_ms": ms, "program": "sleep", "stopped": ms > 10_000});
    left["failures"][0]["left_running"] = wait(10_003);
    left["targets"][1]["left_running"] = wait(4_000);
    left["targets"][0]["start_wait"] = json!({"waited_ms": 62_000, "why": "memory is low"});
    left["steps"] =
        json!([{"name": "gen", "start_wait": {"waited_ms": 2_000, "why": "memory is low"}}]);
    let left = text(&run::summary(&summary(&left, None), 120, &theme()));
    for line in [
        "left 3, right 4\n     fastgate waited 10s for `sleep`, which the case left running, then stopped it\n",
        "waited: check `api`: fastgate waited 1m02s for room to start a command: memory is low\n",
        "waited: check `web`: fastgate waited 4.0s for `sleep`, which it left running\n",
        "waited: recipe `gen`: fastgate waited 2.0s for room to start a command: memory is low\n",
    ] {
        assert!(left.contains(line), "{left}");
    }
    let green = summary(&settled("green", false), None);
    let lines = text(&run::summary(&green, 120, &theme()));
    assert!(
        lines.ends_with(
            "Passed 4 checks in 1m42s · 1,003 cases · 1 not run · threads 32 of 32, 4% used · idle 35% of the time\n"
        ),
        "{lines}"
    );
}

/// It has a line of its own, where the longest waits stand. A run that has nothing to say of its end
/// has none.
#[test]
fn a_run_says_what_set_its_end_below_its_verdict() {
    let mut doc = settled("green", false);
    doc["targets"][0]["start_wait"] = json!({"waited_ms": 62_000, "why": "memory is low"});
    let shown = |doc: &Value| text(&run::summary(&summary(doc, Some("/l")), 120, &theme()));
    let without = shown(&doc);
    let said = "gen 9.0s, then the build of api and web 16s, then api 1m02s set the end of the run";
    doc["end_set_by"] = json!({"works": [], "text": said});
    let line = format!("end: {said}\n");
    let with = shown(&doc);
    assert_eq!(with.replacen(&line, "", 1), without);
    let after = with.split_once(&line).expect("its line").1;
    assert!(after.starts_with("waited: check `api`: "), "{with}");
}

/// The open warnings of a document stand between its checks and its verdict.
#[test]
fn a_green_run_shows_each_open_warning_and_how_to_ignore_it() {
    let mut doc = settled("green", false);
    let shown = |doc: &Value| text(&run::summary(&summary(doc, None), 200, &theme()));
    let without = shown(&doc);
    doc["warnings"] = json!([{
        "id": "a1b2c3d4", "code": "FG4026", "level": "warning", "subject": "`tool`",
        "cost": {"ms": 9000}, "ignored_at": null, "next": "fastgate explain FG4026",
        "cause": "`tool` did not finish in time,\nand each run waits for it",
    }]);
    let block = "warning FG4026  a1b2c3d4  `tool`: 9.0s\n  \
                 `tool` did not finish in time, and each run waits for it\n  \
                 next: fastgate explain FG4026\n\
                 to ignore a warning, ask the user first, then run: \
                 fastgate improve set <ID> ignored --reason \"…\"\n";
    let with = shown(&doc);
    assert!(with.contains(block), "{with}");
    assert_eq!(with.replacen(block, "", 1), without);
}

#[test]
fn a_run_that_could_not_run_says_why_and_never_claims_a_width() {
    let doc = json!({
        "verdict": {"state": "could_not_run", "reason": "the config could not be read",
                    "targets": {"selected": 0}, "elapsed_ms": 40},
        "next_action": {"kind": "setup", "command": "fastgate check"},
    });
    let s = summary(&doc, None);
    assert_eq!(
        text(&run::summary(&s, 120, &theme())),
        "Could not run the config could not be read · in 40ms\nnext: fastgate check\n"
    );
}

/// Under the bars, each test that hangs has a line of its own: the ones that have longest, then
/// how many more there are.
#[test]
fn the_board_names_the_tests_that_run_far_over_their_usual_time() {
    let origin = Instant::now();
    let mut model = Model::new(origin, vec![planned("web", Some(50), Some(13))]);
    model.start("web", origin);
    let tests = [("hangs", 100), ("next", 90), ("third", 80), ("fourth", 70)];
    let tests = tests.map(|(test, ran)| LongTest {
        test: test.into(),
        ran_ms: ran * 1_000,
        usual_ms: Some(400),
        cap_ms: 900_000,
    });
    let now = origin + Duration::from_secs(101);
    model.tests(("web", None), tests.into(), now);
    let board = board(&model.snapshot(now), None);
    let said = |test, ran| format!("web: {test} has run {ran}, usually within 400ms");
    let more = "1 more far over their usual time".to_owned();
    let lines = [
        said("hangs", "1m40s"),
        said("next", "1m30s"),
        said("third", "1m20s"),
        more,
    ];
    assert_eq!(board.notes, lines);
}

/// A run that could not go on says why, with the facts of its error, such as the tests that ran
/// until the stop.
#[test]
fn the_summary_of_a_stopped_run_names_the_tests_that_ran() {
    let ran = "ran until the stop: web: hangs, for 14m02s, usually within 400ms";
    let doc = json!({
        "verdict": {"state": "could_not_run", "reason": "the run was interrupted"},
        "diagnostics": [
            {"severity": "warning", "cause": "the run was interrupted", "notes": ["not this"]},
            {"severity": "error", "cause": "the run was interrupted", "notes": [ran, "a: b"]},
        ],
    });
    let shown = text(&run::summary(&summary(&doc, Some("/l")), 200, &theme()));
    let tail = format!("the run was interrupted · in unknown\nnote: {ran}\nnote: a: b\nlog: /l\n");
    assert!(shown.ends_with(&tail), "{shown}");
}

#[test]
fn the_live_summary_names_the_admission_wait_beside_the_critical_path() {
    let mut doc = settled("green", false);
    doc["queue_wait"] = json!({"ms": 95_816, "kind": "floor"});
    doc["end_set_by"] = json!({"text": "work set the end"});
    let lines = text(&run::summary(&summary(&doc, None), 120, &theme()));
    assert!(lines.contains("end: work set the end\n"), "{lines}");
    assert!(
        lines.contains("queue: waited 1m35s for memory\n"),
        "{lines}"
    );
}
