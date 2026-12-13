use super::{Claim, rule};
use crate::commands::native_check::Kind;
use fastgate_diag::codes::lint;
use fastgate_diag::findings::result::{Evidence, Invocation, InvocationExit, Status, UnitResult};
use fastgate_workspace::select::Rung;
use std::collections::BTreeSet;

fn paths(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn passed(covered: &[&str]) -> UnitResult {
    let files = paths(covered);
    let mut evidence = Evidence::files(UnitResult::new("web-tsc", "tsc"), &files);
    evidence
        .record_invocation(Invocation {
            unit: ("web-tsc", "tsc"),
            exit: InvocationExit::Clean,
            supplied: &files,
            checked: &files,
            excluded: &[],
            dependencies: &[],
            findings: Vec::new(),
        })
        .expect("a clean check of every file");
    evidence.finish()
}

#[test]
fn a_verified_pass_that_carries_its_covered_paths_satisfies_the_rule() {
    let unit = passed(&["app/a.ts", "app/b.ts"]);
    let claims = [Claim::of(Rung::Typecheck, &unit)];
    let sources = paths(&["app/a.ts", "app/b.ts"]);
    assert!(rule(Kind::Typecheck, &sources, &claims).is_none());
}

#[test]
fn one_missing_gate_source_gives_uncovered() {
    let unit = passed(&["app/a.ts"]);
    let claims = [Claim::of(Rung::Typecheck, &unit)];
    let sources = paths(&["app/a.ts", "outside.ts"]);
    let missing = rule(Kind::Typecheck, &sources, &claims).expect("an uncovered source");
    assert_eq!(missing.code.id, lint::UNCOVERED_SOURCE.id);
    assert_eq!(missing.notes, ["outside.ts"]);
    assert_eq!(
        missing.cause,
        "typecheck did not cover 1 changed source path(s)"
    );
}

#[test]
fn a_format_pass_cannot_supply_lint_coverage() {
    let covered = set(&["outside.ts"]);
    let format = Claim {
        rung: Rung::Format,
        status: Status::Passed,
        covered: &covered,
    };
    let lint = Claim {
        rung: Rung::Lint,
        ..format
    };
    let sources = paths(&["outside.ts"]);
    assert!(rule(Kind::Lint, &sources, &[format]).is_some());
    assert!(rule(Kind::Lint, &sources, &[format, lint]).is_none());
}

#[test]
fn only_a_passing_unit_covers_and_a_failure_reports_no_coverage() {
    let covered = set(&["app/a.ts"]);
    let sources = paths(&["app/a.ts"]);
    let claim = |status| Claim {
        rung: Rung::Typecheck,
        status,
        covered: &covered,
    };
    assert!(rule(Kind::Typecheck, &sources, &[claim(Status::NotRun)]).is_some());
    assert!(rule(Kind::Typecheck, &sources, &[claim(Status::Failed)]).is_none());
}

#[test]
fn no_gate_source_needs_no_claim() {
    assert!(rule(Kind::Lint, &[], &[]).is_none());
}
