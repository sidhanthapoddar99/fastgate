//! Unit results and the evidence behind them, from completed and interrupted checks.

use fastgate_diag::findings::result::{Evidence, Invocation, InvocationExit};
use fastgate_diag::findings::{Finding, Level, UnitResult};
use std::collections::BTreeSet;

/// The findings of a unit stand in one order in every document, whatever order its tool gave.
#[test]
fn a_finding_of_the_whole_run_comes_before_those_of_a_file() {
    let files = ["a.py".into()];
    let mut in_file = Finding::new(Level::Error, "`os` imported but unused");
    in_file.file = Some("a.py".into());
    let mut evidence = Evidence::files(UnitResult::new("a", "ruff"), &files);
    evidence
        .record_invocation(Invocation {
            unit: ("a", "ruff"),
            exit: InvocationExit::Findings,
            supplied: &files,
            checked: &files,
            excluded: &[],
            dependencies: &[],
            findings: vec![in_file, Finding::new(Level::Warning, "run-wide")],
        })
        .expect("coverage");
    let finished = evidence.finish();
    let found = finished.findings().iter().map(|f| f.file.as_deref());
    assert_eq!(found.collect::<Vec<_>>(), [None, Some("a.py")]);
}

#[test]
fn external_evidence_needs_a_check_or_explicit_exclusion_for_every_operand() {
    let unit = UnitResult::new("a", "ruff");
    let paths = ["a.py".into(), "b.py".into()];
    let mut evidence = Evidence::files(unit, &paths);
    for (checked, excluded, exit, valid) in [
        (&paths[..1], &paths[1..1], InvocationExit::Clean, false),
        (&paths[..1], &paths[..1], InvocationExit::Clean, false),
        (&paths[..1], &paths[1..], InvocationExit::Findings, false),
        (&paths[..1], &paths[1..], InvocationExit::Clean, true),
    ] {
        assert_eq!(
            evidence
                .record_invocation(Invocation {
                    unit: ("a", "ruff"),
                    exit,
                    supplied: &paths,
                    checked,
                    excluded,
                    dependencies: &[],
                    findings: Vec::new(),
                })
                .is_ok(),
            valid,
        );
    }
    let finished = evidence.finish();
    assert_eq!(finished.checked(), 1);
    assert_eq!(
        finished.covered_paths(),
        &BTreeSet::from(["a.py".to_owned()])
    );
    let empty = Evidence::files(UnitResult::new("a", "ruff"), &[]).finish();
    assert_eq!(empty.status(), fastgate_diag::findings::Status::NotRun);
}

#[test]
fn a_units_status_name_is_the_word_serde_writes() {
    use fastgate_diag::findings::result::Status;
    for status in [Status::Passed, Status::Failed, Status::NotRun] {
        assert_eq!(serde_json::to_value(status).expect("a word"), status.name());
    }
}
