//! Each unit's native report has its own allowance, so many units in one run never use up each
//! other's room, and a unit that passes its own limit is named with the limit it passed.

use crate::common::{Project, codes};
use fastgate_diag::findings::{Status, UnitResult};
use fastgate_lint::{Control, Ctx, Job, ReportLimits, Scope, run_jobs};
use fastgate_workspace::check::{Tool, Unit};
use std::time::Duration;

const UNITS: usize = 12;

/// A Ruff project with `files` Python files, `bad` of them with a finding each.
fn project(files: usize, bad: usize) -> Project {
    let mut p = Project::new(Tool::Ruff, &[]);
    for index in 0..files {
        let text = if index < bad { "bad\n" } else { "x = 1\n" };
        p.put(&format!("app/src/module_{index:04}.py"), text);
    }
    p
}

/// `count` units over the same files, each under its own name.
fn units(p: &Project, count: usize) -> Vec<Unit> {
    (0..count)
        .map(|index| {
            let mut unit = p.unit(Tool::Ruff, &["src"], &[]);
            unit.name = format!("app-ruff-{index:02}");
            unit
        })
        .collect()
}

fn run(p: &Project, units: &[Unit], bytes: usize, findings: usize) -> Vec<UnitResult> {
    let jobs: Vec<_> = units
        .iter()
        .map(|unit| Job {
            unit,
            scope: Scope::Full,
            limit: Duration::from_secs(30),
        })
        .collect();
    let ctx = Ctx {
        root: p.root(),
        project_files: &p.files,
        threads: 2,
        limit: Duration::from_secs(30),
        control: Control {
            report_limits: Some(ReportLimits { bytes, findings }),
            ..Control::default()
        },
    };
    run_jobs(&jobs, ctx, 2)
        .into_iter()
        .map(|result| result.expect("a full unit ends with a result"))
        .collect()
}

#[test]
fn many_clean_units_each_fit_their_own_byte_allowance() {
    // About 20 KiB of report per unit: each fits 64 KiB, and all of them together do not.
    let p = project(120, 0);
    let units = units(&p, UNITS);
    let results = run(&p, &units, 64 << 10, 20_000);
    for result in &results {
        assert_eq!(
            result.status(),
            Status::Passed,
            "{}: {:?}",
            result.name(),
            result.problems()
        );
    }
}

#[test]
fn many_units_with_findings_each_fit_their_own_finding_allowance() {
    let p = project(6, 3);
    let units = units(&p, UNITS);
    let results = run(&p, &units, 8 << 20, 5);
    for result in &results {
        assert_eq!(
            result.status(),
            Status::Failed,
            "{}: {:?}",
            result.name(),
            result.problems()
        );
        assert_eq!(result.findings().len(), 3, "{}", result.name());
    }
}

#[test]
fn a_unit_past_its_own_byte_limit_is_named_with_the_limit() {
    let p = project(120, 0);
    let results = run(&p, &units(&p, 1), 1 << 10, 20_000);
    assert_eq!(codes(&results[0]), ["FG9004"]);
    let cause = &results[0].problems()[0].cause;
    assert!(
        cause.starts_with("app-ruff-00: ") && cause.contains("passed its limit of 1.0 KiB"),
        "{cause}"
    );
}

#[test]
fn a_unit_past_its_own_finding_limit_is_named_with_the_limit() {
    let p = project(6, 3);
    let results = run(&p, &units(&p, 1), 8 << 20, 2);
    assert_eq!(codes(&results[0]), ["FG9015"]);
    let cause = &results[0].problems()[0].cause;
    assert!(
        cause.starts_with("app-ruff-00: ") && cause.contains("limit of 2 findings"),
        "{cause}"
    );
}
