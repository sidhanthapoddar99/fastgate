//! A run's exit from its targets: the worst of them, and only a clean miss is ever excused.

use super::*;
use crate::contract::{Listing, Report, RunEnd};
use crate::judge::evidence::Evidence;
use crate::verdict::decide;

/// A target judged from `selection` and an end with `exit` and `report`.
fn target(name: &str, selection: Listing, exit: i32, rows: Vec<crate::CaseResult>) -> TargetReport {
    let end = RunEnd {
        exit: Some(exit),
        killed: false,
        report: Report::Read(rows),
        crashed: false,
        no_cases: exit == 4,
    };
    let v = decide(&Evidence::new(name, selection, Some(end)));
    let mut t = faulted(
        name,
        PathBuf::from(format!("{name}.log")),
        Diagnostic::error(&code::NOT_RUN, "x"),
    );
    t.status = v.status;
    t.cases = v.cases;
    t.diagnostics = v.diagnostics;
    t.filter_missed = v.filter_missed;
    t
}

fn passed(name: &str) -> TargetReport {
    let id = crate::CaseId(format!("{name} a"));
    let row = crate::CaseResult::new(id.clone(), crate::Reported::Passed, None);
    target(name, Listing::Cases(vec![id]), 0, vec![row])
}

fn failed(name: &str) -> TargetReport {
    let id = crate::CaseId(format!("{name} a"));
    let row = crate::CaseResult::new(id.clone(), crate::Reported::Failed, None);
    target(name, Listing::Cases(vec![id]), 100, vec![row])
}

fn miss() -> Listing {
    Listing::Missed(Diagnostic::error(&code::FILTER_MATCHES_NOTHING, "missed"))
}

/// A clean miss with an explicit empty-run outcome.
fn missed(name: &str) -> TargetReport {
    target(name, miss(), 4, Vec::new())
}

/// A miss beside a runner that crashed: the crash must stand.
fn missed_after_a_crash(name: &str) -> TargetReport {
    let t = target(name, miss(), 101, Vec::new());
    assert_eq!(t.status, TargetStatus::NotRun);
    t
}

/// A selected case with no result.
fn missing(name: &str) -> TargetReport {
    let id = crate::CaseId(format!("{name} a"));
    target(name, Listing::Cases(vec![id]), 0, Vec::new())
}

#[test]
fn a_run_exits_with_its_worst_target_and_excuses_only_a_clean_miss() {
    type Make = fn(&str) -> TargetReport;
    let table: &[(&[Make], u8)] = &[
        (&[passed, passed], 0),
        (&[passed, failed], 1),
        (&[passed, missing], 3),
        (&[failed, missing], 3),
        (&[passed, missed], 0),
        (&[missed, missed], 2),
        (&[passed, missed_after_a_crash], 3),
        (&[missed, missed_after_a_crash], 3),
        (&[failed, missed], 1),
        (&[missing, missed], 3),
    ];
    for (row, want) in table {
        let mut targets: Vec<TargetReport> = row
            .iter()
            .enumerate()
            .map(|(i, make)| make(&format!("t{i}")))
            .collect();
        spare_filter_misses(&mut targets);
        let statuses: Vec<_> = targets.iter().map(|t| t.status).collect();
        assert_eq!(exit_of(&targets), *want, "{statuses:?}");
        let said = targets
            .iter()
            .map(|t| fastgate_diag::exit_code(&t.diagnostics))
            .max();
        assert_eq!(said, Some(*want), "the diagnostics agree: {statuses:?}");
    }
}

#[test]
fn an_empty_target_aggregate_without_a_no_work_reason_cannot_pass() {
    assert_eq!(exit_of(&[]), 3);
}

#[test]
fn a_run_that_stopped_early_names_no_text_its_targets_left_over() {
    let filter = Filter::holds(vec!["foo".into(), "bar".into()]).expect("two texts");
    let mut ran = TargetReport::unmeasured("a", TargetStatus::Failed, PathBuf::from("a.log"), "-");
    ran.unmatched = vec!["bar".into()];
    let mut report = super::Report {
        targets: vec![ran],
        ..super::Report::default()
    };
    let named = report.missed_texts(&filter, str::to_owned);
    assert_eq!(named.len(), 1, "{named:?}");
    report.stopped = Some(Stopped {
        target: "a".into(),
        target_completion: TargetCompletion::Stopped,
        first_case: None,
        neighbourhood: Vec::new(),
        not_run: None,
        untouched_targets: vec!["b".into()],
        untouched_parts: Vec::new(),
    });
    assert!(report.missed_texts(&filter, str::to_owned).is_empty());
}
