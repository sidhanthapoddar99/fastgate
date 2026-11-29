use super::*;

fn id(s: &str) -> CaseId {
    CaseId(s.to_owned())
}

fn r(s: &str, reported: Reported, ms: u64) -> CaseResult {
    CaseResult::new(id(s), reported, Some(Duration::from_millis(ms)))
}

fn end(exit: i32, report: Option<Vec<CaseResult>>) -> RunEnd {
    RunEnd {
        exit: Some(exit),
        killed: false,
        report,
        crashed: false,
        unreadable: None,
    }
}

fn inputs<'a>(selected: &'a [CaseId], end: &'a RunEnd, over_full: bool) -> Inputs<'a> {
    Inputs {
        target: "t",
        selected,
        streamed: &[],
        end,
        wants_report: true,
        budget: Some(Duration::from_millis(100)),
        over_full,
    }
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
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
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
fn over_budget_fails_and_on_an_over_full_machine_is_unjudged() {
    let sel = [id("a")];
    let e = end(0, Some(vec![r("a", Reported::Passed, 150)]));
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(v.status, TargetStatus::Failed);
    assert_eq!(v.cases[0].why, Some(Why::OverBudget));
    assert_eq!(codes(&v), ["FG6011"]);
    let v = judge(&inputs(&sel, &e, true));
    assert_eq!(v.cases[0].status, CaseStatus::Unjudged);
    assert_eq!(codes(&v), ["FG6023"]);
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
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
    assert_eq!(v.status, TargetStatus::Failed);
    assert_eq!(codes(&v), ["FG6010", "FG6020"]);
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3, "not run wins");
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
        report: None,
        crashed: false,
        unreadable: None,
    };
    let mut i = inputs(&sel, &e, false);
    i.wants_report = false;
    let streamed = [r("a", Reported::Passed, 5)];
    i.streamed = &streamed;
    let v = judge(&i);
    assert_eq!(v.cases[0].status, CaseStatus::Passed);
    assert_eq!(v.cases[1].status, CaseStatus::NotRun);
    assert_eq!(codes(&v), ["FG6020", "FG6027"]);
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
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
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
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn a_whole_command_stopped_at_its_cap_on_a_healthy_machine_is_exit_1() {
    let sel = [id("t")];
    let e = RunEnd {
        exit: None,
        killed: true,
        report: Some(vec![CaseResult {
            whole: true,
            ..r("t", Reported::TimedOut, 300)
        }]),
        crashed: false,
        unreadable: None,
    };
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(v.status, TargetStatus::Failed);
    assert_eq!(
        fast_gate_diag::exit_code(&v.diagnostics),
        1,
        "{:?}",
        codes(&v)
    );
}

#[test]
fn a_kill_with_every_case_passed_is_never_green() {
    let sel = [id("a")];
    let e = RunEnd {
        exit: None,
        killed: true,
        report: Some(vec![r("a", Reported::Passed, 5)]),
        crashed: false,
        unreadable: None,
    };
    let v = judge(&inputs(&sel, &e, false));
    assert_ne!(v.status, TargetStatus::Passed);
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn cases_that_ended_before_the_runner_stopped_keep_their_results() {
    let fault = Diagnostic::error(&code::NO_REPORT, "the report does not parse");
    let streamed = [r("a", Reported::Passed, 5), r("b", Reported::Failed, 5)];
    let v = cut_short(fault, &streamed, Some(Duration::from_secs(1)), false);
    assert_eq!(v.cases.len(), 2);
    assert_eq!(v.status, TargetStatus::Failed);
    assert_eq!(v.cases[1].status, CaseStatus::Failed);
    let fault = Diagnostic::error(&code::NO_REPORT, "the report does not parse");
    let v = cut_short(fault, &streamed[..1], Some(Duration::from_secs(1)), false);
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
        report: Some(vec![r("a", Reported::TimedOut, 300)]),
        crashed: false,
        unreadable: None,
    };
    let v = judge(&inputs(&sel, &e, true));
    assert_eq!(v.cases[0].status, CaseStatus::Unjudged);
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
    let v = judge(&inputs(&sel, &e, false));
    assert_eq!(v.cases[0].status, CaseStatus::Failed);
}

/// A run fast-gate killed at the target's cap, built from `end` so it reads the same on every
/// shape of `RunEnd`.
fn killed_end(report: Option<Vec<CaseResult>>) -> RunEnd {
    let mut e = end(0, report);
    e.exit = None;
    e.killed = true;
    e
}

#[test]
fn an_earlier_case_timeout_never_hides_a_later_kill_of_the_runner() {
    let sel = [id("a"), id("b")];
    let e = killed_end(Some(vec![
        r("a", Reported::TimedOut, 300),
        r("b", Reported::Passed, 5),
    ]));
    let v = judge(&inputs(&sel, &e, false));
    assert!(codes(&v).contains(&"FG6027"), "{:?}", codes(&v));
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn a_report_of_repeated_skips_is_a_contradiction_not_no_tests() {
    let e = end(
        0,
        Some(vec![
            r("a", Reported::Skipped, 0),
            r("a", Reported::Skipped, 0),
        ]),
    );
    let v = judge(&inputs(&[], &e, false));
    assert_eq!(v.status, TargetStatus::NotRun, "{:?}", codes(&v));
    assert!(codes(&v).contains(&"FG6033"), "{:?}", codes(&v));
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn one_contested_case_leaves_every_other_result_standing() {
    let sel = [id("a"), id("b"), id("c")];
    let e = end(
        100,
        Some(vec![
            r("a", Reported::Passed, 5),
            r("a", Reported::Passed, 5),
            r("b", Reported::Failed, 5),
            r("c", Reported::Passed, 5),
        ]),
    );
    let v = judge(&inputs(&sel, &e, false));
    let status = |n: &str| {
        v.cases
            .iter()
            .find(|c| c.result.id.0 == n)
            .map(|c| c.status)
    };
    assert_eq!(status("b"), Some(CaseStatus::Failed), "b's failure stands");
    assert_eq!(status("c"), Some(CaseStatus::Passed), "c keeps its pass");
    assert_eq!(status("a"), Some(CaseStatus::NotRun), "a is outstanding");
    assert!(
        v.diagnostics.iter().any(|d| d.cause.contains("`a`")),
        "{:?}",
        v.diagnostics
    );
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn a_runner_that_failed_with_only_an_over_budget_pass_disagrees_with_its_report() {
    let sel = [id("a")];
    let e = end(1, Some(vec![r("a", Reported::Passed, 300)]));
    let v = judge(&inputs(&sel, &e, false));
    assert!(codes(&v).contains(&"FG6022"), "{:?}", codes(&v));
    assert!(
        codes(&v).contains(&"FG6011"),
        "the budget fault stands too: {:?}",
        codes(&v)
    );
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn an_empty_report_from_a_runner_that_failed_is_not_no_tests() {
    let e = end(1, Some(Vec::new()));
    let v = judge(&inputs(&[], &e, false));
    assert_eq!(v.status, TargetStatus::NotRun, "{:?}", codes(&v));
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
    let k = killed_end(Some(Vec::new()));
    assert_eq!(
        fast_gate_diag::exit_code(&judge(&inputs(&[], &k, false)).diagnostics),
        3
    );
}

#[test]
fn an_unreadable_report_keeps_the_streamed_results_and_names_the_rest() {
    let sel = [id("a"), id("b")];
    let streamed = [r("a", Reported::Failed, 5)];
    let mut e = end(100, None);
    e.unreadable = Some("not XML".into());
    let mut i = inputs(&sel, &e, false);
    i.streamed = &streamed;
    let v = judge(&i);
    let status = |n: &str| {
        v.cases
            .iter()
            .find(|c| c.result.id.0 == n)
            .map(|c| c.status)
    };
    assert_eq!(
        status("a"),
        Some(CaseStatus::Failed),
        "the streamed failure stands"
    );
    assert_eq!(status("b"), Some(CaseStatus::NotRun), "b is outstanding");
    assert!(
        v.diagnostics
            .iter()
            .any(|d| d.cause.contains("could not be read: not XML")),
        "{:?}",
        v.diagnostics
    );
    assert_eq!(fast_gate_diag::exit_code(&v.diagnostics), 3);
}
