use super::*;
use crate::contract::{Report, RunEnd};
use fastgate_diag::codes::run as code;
use std::time::Duration;

fn id(s: &str) -> CaseId {
    CaseId(s.to_owned())
}

fn r(s: &str, reported: Reported, ms: u64) -> CaseResult {
    CaseResult::new(id(s), reported, Some(Duration::from_millis(ms)))
}

/// A run step that exited `exit` with `report`, or with none written.
fn end(exit: i32, report: Option<Vec<CaseResult>>) -> RunEnd {
    RunEnd {
        exit: Some(exit),
        killed: false,
        report: report.map_or(Report::Missing, Report::Read),
        crashed: false,
        no_cases: false,
    }
}

/// What a case-grain run hands the judge, in the shape these tests name it.
struct Inputs<'a> {
    selected: &'a [CaseId],
    end: &'a RunEnd,
    streamed: &'a [CaseResult],
    over_full: bool,
}

fn inputs<'a>(selected: &'a [CaseId], end: &'a RunEnd, over_full: bool) -> Inputs<'a> {
    Inputs {
        selected,
        end,
        streamed: &[],
        over_full,
    }
}

fn judge(i: &Inputs<'_>) -> Verdict {
    let mut e = Evidence::new(
        "t",
        Listing::Cases(i.selected.to_vec()),
        Some(i.end.clone()),
    );
    e.streamed = i.streamed.to_vec();
    e.budget = Some(Duration::from_millis(100));
    e.pressure = Pressure::Measured(i.over_full);
    decide(&e)
}

fn codes(v: &Verdict) -> Vec<&str> {
    v.diagnostics.iter().map(|d| d.code.id).collect()
}

#[test]
fn every_case_passing_in_budget_passes() {
    let sel = [id("a"), id("b")];
    let e = end(
        0,
        Some(vec![
            r("a", Reported::Passed, 5),
            r("b", Reported::Passed, 99),
        ]),
    );
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(v.status, TargetStatus::Passed);
    assert!(v.diagnostics.is_empty(), "{:?}", v.diagnostics);
}

#[test]
fn a_selected_case_with_no_result_is_not_run_exit_3() {
    let sel = [id("a"), id("b")];
    let e = end(0, Some(vec![r("a", Reported::Passed, 5)]));
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(v.status, TargetStatus::NotRun);
    assert_eq!(codes(&v), ["FG6020"]);
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn a_missing_report_is_exit_3_even_when_the_stream_passed() {
    let sel = [id("a")];
    let e = end(0, None);
    let mut i = inputs(&sel, &e, false);
    let streamed = [r("a", Reported::Passed, 5)];
    i.streamed = &streamed;
    let v = judge(&i);
    assert_eq!(codes(&v), ["FG6021"]);
    assert_eq!(v.status, TargetStatus::NotRun);
}

#[test]
fn a_failing_exit_with_every_case_passed_is_exit_3() {
    let sel = [id("a")];
    let e = end(101, Some(vec![r("a", Reported::Passed, 5)]));
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(codes(&v), ["FG6022"]);
}

#[test]
fn a_slow_pass_warns_with_the_test_time_and_limit_whatever_the_load() {
    let sel = [id("close"), id("late")];
    let rows = vec![
        r("close", Reported::Passed, 100),
        r("late", Reported::Passed, 150),
    ];
    let e = end(0, Some(rows));
    for full in [false, true] {
        let v = judge(&inputs(&sel, &e, full));
        assert_eq!(v.status, TargetStatus::Passed);
        assert!(
            v.cases
                .iter()
                .all(|c| c.status == CaseStatus::Passed && c.why.is_none())
        );
        assert_eq!(codes(&v), ["FG6011"]);
        let warning = &v.diagnostics[0];
        assert_eq!(warning.severity, Severity::Warning);
        for word in ["late", "150ms", "100ms"] {
            assert!(warning.cause.contains(word), "{warning:?}");
        }
        assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 0);
    }
}

/// A passed case whose report gives no time of its own, such as one whose libtest summary another
/// harness's covers, is held to the bound of its time, the wall time of its process, by the rule a
/// timed case gets. Only a case with neither a time nor a bound is unjudged.
#[test]
fn a_passed_case_with_no_time_is_held_to_its_bound_like_a_time() {
    let sel = [id("a")];
    let bounded = |ms: Option<u64>| {
        let mut row = CaseResult::new(id("a"), Reported::Passed, None);
        row.at_most = ms.map(Duration::from_millis);
        end(0, Some(vec![row]))
    };
    let v = judge(&inputs(&sel, &bounded(Some(80)), false));
    assert_eq!(v.status, TargetStatus::Passed, "{:?}", v.diagnostics);
    let over = bounded(Some(150));
    for full in [false, true] {
        let v = judge(&inputs(&sel, &over, full));
        assert_eq!(v.status, TargetStatus::Passed);
        assert_eq!(codes(&v), ["FG6011"]);
        assert!(v.diagnostics[0].cause.contains("upper bound"));
    }
    let v = judge(&inputs(&sel, &bounded(None), false));
    assert_eq!(v.cases[0].why, Some(Why::NoTime));
}

#[test]
fn failures_and_time_outs_fail_and_skipped_selected_cases_are_not_run() {
    let sel = [id("a"), id("b"), id("c")];
    let e = end(
        100,
        Some(vec![
            r("a", Reported::Failed, 5),
            r("b", Reported::TimedOut, 300),
            r("c", Reported::Skipped, 0),
        ]),
    );
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(
        v.status,
        TargetStatus::NotRun,
        "a case with no result is never only a failure"
    );
    assert_eq!(v.cases[0].status, CaseStatus::Failed, "a's failure stands");
    assert_eq!(codes(&v), ["FG6010", "FG6020"]);
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3, "not run wins");
}

#[test]
fn nothing_selected_is_no_tests_and_fails() {
    let e = end(0, Some(vec![]));
    let v = judge(&inputs(&[], &e, false));
    assert_eq!(v.status, TargetStatus::NoTests);
    assert_eq!(codes(&v), ["FG6013"]);
}

#[test]
fn a_killed_run_keeps_what_finished() {
    let sel = [id("a"), id("b")];
    let e = RunEnd {
        exit: None,
        killed: true,
        report: Report::Missing,
        crashed: false,
        no_cases: false,
    };
    let mut i = inputs(&sel, &e, false);
    let streamed = [r("a", Reported::Passed, 5)];
    i.streamed = &streamed;
    let v = judge(&i);
    assert_eq!(v.cases[0].status, CaseStatus::Passed);
    assert_eq!(v.cases[1].status, CaseStatus::NotRun);
    assert_eq!(codes(&v), ["FG6021", "FG6020", "FG6027"]);
}

#[test]
fn a_report_that_names_a_case_twice_is_exit_3_whatever_its_last_row_says() {
    let sel = [id("a")];
    let e = end(
        0,
        Some(vec![
            r("a", Reported::Failed, 5),
            r("a", Reported::Passed, 5),
        ]),
    );
    let v = judge(&inputs(&sel, &e, false));
    assert_ne!(v.status, TargetStatus::Passed);
    assert!(codes(&v).contains(&"FG6033"), "{:?}", codes(&v));
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn a_report_row_for_a_case_nobody_selected_is_exit_3() {
    let sel = [id("lib works")];
    let e = end(
        0,
        Some(vec![
            r("lib works", Reported::Passed, 5),
            r("bin works", Reported::Passed, 5),
        ]),
    );
    let v = judge(&inputs(&sel, &e, false));
    assert!(codes(&v).contains(&"FG6033"), "{:?}", codes(&v));
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn a_whole_command_stopped_at_its_cap_on_a_healthy_machine_is_exit_1() {
    let sel = [id("t")];
    let e = RunEnd {
        exit: None,
        killed: true,
        report: Report::Read(vec![CaseResult {
            whole: true,
            ..r("t", Reported::TimedOut, 300)
        }]),
        crashed: false,
        no_cases: false,
    };
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(v.status, TargetStatus::Failed);
    assert_eq!(
        fastgate_diag::exit_code(&v.diagnostics),
        1,
        "{:?}",
        codes(&v)
    );
}

#[test]
fn cases_that_ended_before_the_runner_stopped_keep_their_results() {
    let cut = |streamed: &[CaseResult]| {
        let fault = Diagnostic::error(&code::NO_REPORT, "the report does not parse");
        let mut e = Evidence::stopped("t", fault);
        e.streamed = streamed.to_vec();
        e.budget = Some(Duration::from_secs(1));
        decide(&e)
    };
    let streamed = [r("a", Reported::Passed, 5), r("b", Reported::Failed, 5)];
    let v = cut(&streamed);
    assert_eq!(v.cases.len(), 2);
    assert_eq!(v.cases[1].status, CaseStatus::Failed, "b's failure stands");
    assert_eq!(
        v.status,
        TargetStatus::NotRun,
        "but the target could not be judged"
    );
    let v = cut(&streamed[..1]);
    assert_eq!(
        v.status,
        TargetStatus::NotRun,
        "a pass that is cut short never passes"
    );
}

#[test]
fn a_case_stopped_at_its_cap_on_an_over_full_machine_is_unjudged() {
    let sel = [id("a")];
    let e = RunEnd {
        exit: Some(100),
        killed: false,
        report: Report::Read(vec![r("a", Reported::TimedOut, 300)]),
        crashed: false,
        no_cases: false,
    };
    let v = judge(&inputs(&sel, &e, true));
    assert_eq!(v.cases[0].status, CaseStatus::Unjudged);
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(v.cases[0].status, CaseStatus::Failed);
}

mod ends;
mod table;

#[test]
fn a_passing_report_cannot_overwrite_a_selected_cases_streamed_failure() {
    let selected = [id("a")];
    let ended = end(0, Some(vec![r("a", Reported::Passed, 5)]));
    let streamed = [r("a", Reported::Failed, 6)];
    let mut evidence = inputs(&selected, &ended, false);
    evidence.streamed = &streamed;
    let verdict = judge(&evidence);
    assert_eq!(verdict.status, TargetStatus::NotRun);
    assert_eq!(verdict.cases[0].status, CaseStatus::Failed);
    assert!(codes(&verdict).contains(&"FG6033"));
}

#[test]
fn each_status_name_is_the_word_serde_writes_and_reads_back() {
    for status in TargetStatus::ALL {
        assert_eq!(serde_json::to_value(status).expect("a word"), status.name());
        assert_eq!(TargetStatus::named(status.name()), Some(status));
    }
    for status in CaseStatus::ALL {
        assert_eq!(serde_json::to_value(status).expect("a word"), status.name());
    }
    assert_eq!(TargetStatus::named("filtered"), None);
}

#[test]
fn a_reason_is_named_by_the_word_serde_writes() {
    let all = [
        Why::Failed,
        Why::Flaky,
        Why::TimedOut,
        Why::OverBudget,
        Why::NoResult,
        Why::NoTime,
    ];
    for why in all {
        let written = serde_json::to_value(why).expect("a reason writes");
        assert_eq!(written, why.name(), "{why:?}");
    }
}

#[test]
fn a_part_without_a_test_passes_on_its_build_alone() {
    let part = |end: Option<RunEnd>| {
        let selection = Listing::Untested(vec!["p".into()]);
        let v = decide(&Evidence::new("t", selection, end));
        (v.status, v.skipped.len(), v.untested.len())
    };
    let ignored = vec![r("a", Reported::Skipped, 0)];
    let passed = part(Some(end(0, Some(ignored))));
    assert_eq!(passed, (TargetStatus::Passed, 1, 1));
    let ran = vec![r("a", Reported::Passed, 1)];
    for end in [None, Some(end(0, Some(ran))), Some(end(0, None))] {
        assert_eq!(part(end).0, TargetStatus::NotRun);
    }
}
