//! Unit results, the evidence behind them, and SARIF output from completed and interrupted checks.

use fastgate_diag::findings::result::{Evidence, Invocation, InvocationExit};
use fastgate_diag::findings::{Finding, Level, UnitResult, sarif};
use std::collections::BTreeSet;

#[test]
fn sarif_marks_a_unit_that_did_not_run_as_not_executed() {
    let mut stopped = UnitResult::new("api-ruff", "ruff");
    stopped.version = Some("0.17.6".into());
    let stopped = stopped.not_run(fastgate_diag::Diagnostic::error(
        &fastgate_diag::codes::lint::TOOL_TIMEOUT,
        "api-ruff: ruff ran past 600s and was stopped",
    ));
    let log = sarif::log(&[stopped]);
    let run = &log["runs"][0];
    assert_eq!(
        run["invocations"][0]["executionSuccessful"], false,
        "{log:#}"
    );
}

#[test]
fn sarif_locations_are_encoded_uris() {
    let mut r = UnitResult::new("u", "ruff");
    r.version = Some("1".into());
    let mut f = Finding::new(Level::Error, "m");
    f.file = Some("dir/a b#c%.py".into());
    let files = ["dir/a b#c%.py".into()];
    let mut evidence = Evidence::files(r, &files);
    evidence
        .record_invocation(Invocation {
            unit: ("u", "ruff"),
            exit: InvocationExit::Findings,
            supplied: &files,
            checked: &files,
            excluded: &[],
            dependencies: &[],
            findings: vec![f],
        })
        .expect("coverage");
    let log = sarif::log(&[evidence.finish()]);
    let uri = &log["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["artifactLocation"]
        ["uri"];
    assert_eq!(uri, "dir/a%20b%23c%25.py");
}

#[test]
fn a_sarif_log_meets_the_sarif_schema() {
    let text = include_str!("fixtures/sarif-schema-2.1.0.json");
    let schema: serde_json::Value = serde_json::from_str(text).expect("schema");
    let validator = jsonschema::validator_for(&schema).expect("a valid schema");
    let mut ran = UnitResult::new("api-ruff", "ruff");
    ran.version = Some("0.17.6".into());
    let mut f = Finding::new(Level::Warning, "w");
    f.file = Some("/outside/a b.py".into());
    f.line = Some(3);
    f.column = Some(1);
    f.rule = Some("F401".into());
    let files = ["/outside/a b.py".into()];
    let mut evidence = Evidence::files(ran, &files);
    evidence
        .record_invocation(Invocation {
            unit: ("api-ruff", "ruff"),
            exit: InvocationExit::Clean,
            supplied: &files,
            checked: &files,
            excluded: &[],
            dependencies: &[],
            findings: vec![f],
        })
        .expect("coverage");
    let ran = evidence.finish();
    let stopped = UnitResult::new("web-tsc", "tsc").not_run(fastgate_diag::Diagnostic::error(
        &fastgate_diag::codes::lint::TOOL_MISSING,
        "web-tsc: tsc could not start",
    ));
    let log = sarif::log(&[ran, stopped]);
    let errors: Vec<String> = validator.iter_errors(&log).map(|e| e.to_string()).collect();
    assert!(errors.is_empty(), "{errors:#?}");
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
