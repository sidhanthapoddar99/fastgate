use super::{Claim, rule};
use crate::commands::native_check::Kind;
use fastgate_diag::codes::lint;
use fastgate_diag::findings::result::{
    Evidence, Invocation, InvocationExit, Reported, Status, UnitResult,
};
use fastgate_workspace::check::Tool;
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
            reported: Reported::Files(&files),
            dependencies: &[],
            findings: Vec::new(),
        })
        .expect("a clean check of every file");
    evidence.finish()
}

fn claim<'a>(rung: Rung, tool: Tool, unit: &'a UnitResult) -> Claim<'a> {
    Claim {
        name: unit.name(),
        rung,
        tool,
        status: unit.status(),
        covered: unit.covered_paths(),
    }
}

#[test]
fn a_verified_pass_that_carries_its_covered_paths_satisfies_the_rule() {
    let unit = passed(&["app/a.ts", "app/b.ts"]);
    let claims = [claim(Rung::Typecheck, Tool::Tsc, &unit)];
    let sources = paths(&["app/a.ts", "app/b.ts"]);
    assert!(rule(Kind::Typecheck, &sources, &claims).is_none());
}

#[test]
fn one_missing_gate_source_gives_uncovered() {
    let unit = passed(&["app/a.ts"]);
    let claims = [claim(Rung::Typecheck, Tool::Tsc, &unit)];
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
        name: "format",
        rung: Rung::Format,
        tool: Tool::Oxfmt,
        status: Status::Passed,
        covered: &covered,
    };
    let lint = Claim {
        rung: Rung::Lint,
        tool: Tool::Oxlint,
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
        name: "web-tsc",
        rung: Rung::Typecheck,
        tool: Tool::Tsc,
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

#[test]
fn a_lint_clippy_pass_proves_typecheck_and_no_other_tool_or_direction_does() {
    let covered = set(&["src/lib.rs"]);
    let sources = paths(&["src/lib.rs"]);
    let pass = |rung, tool| Claim {
        name: "unit",
        rung,
        tool,
        status: Status::Passed,
        covered: &covered,
    };
    let proves = |kind, rung, tool| rule(kind, &sources, &[pass(rung, tool)]).is_none();
    assert!(proves(Kind::Typecheck, Rung::Lint, Tool::Clippy));
    assert!(!proves(Kind::Lint, Rung::Typecheck, Tool::Clippy));
    assert!(!proves(Kind::Typecheck, Rung::Format, Tool::Clippy));
    assert!(!proves(Kind::Typecheck, Rung::Lint, Tool::Ruff));
    assert!(!proves(Kind::Typecheck, Rung::Lint, Tool::Rustfmt));
}

#[test]
fn a_lint_clippy_pass_proves_only_the_modules_it_checked() {
    let covered = set(&["src/lib.rs"]);
    let lint = Claim {
        name: "clippy",
        rung: Rung::Lint,
        tool: Tool::Clippy,
        status: Status::Passed,
        covered: &covered,
    };
    let sources = paths(&["src/lib.rs", "src/orphan.rs"]);
    let missing = rule(Kind::Typecheck, &sources, &[lint]).expect("an uncovered module");
    assert_eq!(missing.notes, ["src/orphan.rs"]);
}

/// The rung's line names three waived paths with their globs and counts the rest, and a rung that
/// waived nothing says nothing.
#[test]
fn the_waiver_line_shows_three_paths_and_counts_the_rest() {
    use super::{Waived, waived_text};
    assert_eq!(waived_text("lint", &[], 0), "");
    let waived: Vec<_> = ["a.ts", "b.ts", "c.ts", "d.ts", "e.ts"]
        .iter()
        .map(|path| Waived {
            path: format!("scripts/{path}"),
            rule: "scripts/**".to_owned(),
        })
        .collect();
    assert_eq!(
        waived_text("lint", &waived, waived.len()),
        "  lint · intentionally unchecked 5 (scripts/a.ts via scripts/**, scripts/b.ts via \
         scripts/**, scripts/c.ts via scripts/** and 2 more)\n"
    );
}

#[test]
fn a_long_list_keeps_the_full_count_for_text_and_only_a_hundred_names() {
    let paths: Vec<_> = (0..1200).map(|i| format!("src/{i:04}.py")).collect();
    let waived = super::Waivers::of(paths.iter().map(|p| (p.as_str(), "ruff")).collect());
    assert_eq!(waived.shown.len(), 100);
    assert_eq!(waived.count, 1200);
    let text = super::waived_text("lint", &waived.shown, waived.count);
    assert!(text.contains("intentionally unchecked 1200"), "{text}");
    assert!(text.ends_with("and 1197 more)\n"), "{text}");
}
