//! How a runner's end, a contested report and an unreadable one weigh on the verdict.

use super::*;
use crate::running::Long;

/// A run fastgate killed at the target's cap, built from `end` so it reads the same on every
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
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn a_kill_at_the_cap_notes_the_tests_that_had_not_ended() {
    let mut e = Evidence::new("t", Listing::Cases(vec![id("a")]), Some(killed_end(None)));
    let long = |test: &str, ran, usual| Long {
        test: test.into(),
        ran: Duration::from_secs(ran),
        usual,
        cap: Duration::from_secs(900),
    };
    let usual = Some(Duration::from_millis(400));
    e.cut = vec![long("a::hangs", 842, usual), long("b", 9, None)];
    let v = decide(&e);
    let killed = v.diagnostics.iter().find(|d| d.code.id == "FG6027");
    assert_eq!(
        killed.expect("the kill").notes,
        [
            "ran until the stop: a::hangs, for 14m02s, usually within 400ms",
            "ran until the stop: b, for 9.0s, with no usual time yet and a limit of 15m00s",
        ]
    );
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
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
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
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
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
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
}

#[test]
fn an_empty_report_from_a_runner_that_failed_is_not_no_tests() {
    let e = end(1, Some(Vec::new()));
    let v = judge(&inputs(&[], &e, false));
    assert_eq!(v.status, TargetStatus::NotRun, "{:?}", codes(&v));
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
    let k = killed_end(Some(Vec::new()));
    assert_eq!(
        fastgate_diag::exit_code(&judge(&inputs(&[], &k, false)).diagnostics),
        3
    );
}

#[test]
fn an_unreadable_report_keeps_the_streamed_results_and_names_the_rest() {
    let sel = [id("a"), id("b")];
    let streamed = [r("a", Reported::Failed, 5)];
    let mut e = end(100, None);
    e.report = Report::Unreadable("not XML".into());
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
    assert_eq!(fastgate_diag::exit_code(&v.diagnostics), 3);
}
