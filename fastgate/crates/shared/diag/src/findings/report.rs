//! What the lint, format and typecheck commands share about their results: the totals, the exit
//! code, the findings as text grouped by file, and why each unit that did not run did not.

use super::finding::{Finding, Level};
use crate::findings::result::{Status, UnitResult};
use crate::room::{ROOM, Room};
use crate::{Diagnostic, ExitClass};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Write;

/// The totals over every unit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub units: usize,
    pub passed: usize,
    pub failed: usize,
    pub not_run: usize,
    pub errors: usize,
    pub warnings: usize,
    /// The files the units cover.
    pub files: usize,
}

impl Summary {
    pub fn of(results: &[UnitResult]) -> Self {
        let mut s = Self {
            units: results.len(),
            ..Self::default()
        };
        for r in results {
            match r.status() {
                Status::Passed => s.passed += 1,
                Status::Failed => s.failed += 1,
                Status::NotRun => s.not_run += 1,
            }
            s.errors += r.errors();
            s.warnings += r
                .findings()
                .iter()
                .filter(|f| f.level == Level::Warning)
                .count();
            s.files += r.checked();
        }
        s
    }

    /// The exit class the results claim: could not run when any unit did not run, because what it
    /// would have found is unknown; failed on a failed unit; `None` when all passed.
    pub fn exit(&self) -> Option<ExitClass> {
        if self.not_run > 0 {
            Some(ExitClass::CouldNotRun)
        } else if self.failed > 0 {
            Some(ExitClass::Failed)
        } else {
            None
        }
    }
}

/// Every unit's problems, each noting its unit, for the command's diagnostics.
pub fn problems(results: &[UnitResult]) -> Vec<Diagnostic> {
    results
        .iter()
        .flat_map(|r| {
            r.problems()
                .iter()
                .map(|d| d.clone().note(format!("unit `{}` ({})", r.name, r.tool)))
        })
        .collect()
}

/// The results for a person: the findings grouped by file, then one line per unit, then the
/// verdict. `verb` names the command, such as `lint`.
pub fn text(results: &[UnitResult], verb: &str) -> String {
    let mut out = String::new();
    write_text(&mut out, results, verb).expect("writing to a string");
    out
}

/// Writes the text report, stopping immediately when its writer refuses more output.
pub fn write_text(out: &mut impl Write, results: &[UnitResult], verb: &str) -> std::fmt::Result {
    findings_text(out, results, usize::MAX)?;
    for r in results {
        writeln!(out, "{}", unit_line(r))?;
        if let Some(folder) = &r.waited_for_build_in {
            writeln!(out, "  waited for another Cargo build in {folder}")?;
        }
        if let Some(Room { waited_ms, why }) = &r.start_wait {
            writeln!(out, "  fastgate waited {waited_ms} ms for {ROOM}: {why}")?;
        }
        if let Some(guard) = &r.stale_build_guard {
            let suffix = if guard.retried { " (retried)" } else { "" };
            let units = capped_list(&guard.units, guard.total_units);
            let files = capped_list(&guard.files, guard.total_files);
            writeln!(
                out,
                "  stale-build guard: rebuilt {units} for {files}{suffix}"
            )?;
        }
    }
    writeln!(out, "{}", verdict(&Summary::of(results), verb))
}

fn capped_list(items: &[String], total: usize) -> String {
    let shown = items.join(", ");
    if total > items.len() {
        format!("{shown} (+{} more)", total - items.len())
    } else {
        shown
    }
}

/// The compact report keeps the verdict over all units, even when only a few findings fit.
pub fn write_agent(
    out: &mut impl Write,
    results: &[UnitResult],
    verb: &str,
    max: usize,
) -> std::fmt::Result {
    findings_text(out, results, max)?;
    let mut left = max;
    for unit in results {
        let findings = unit.findings();
        let shown = &findings[..left.min(findings.len())];
        left -= shown.len();
        let status = match unit.status() {
            Status::Passed => continue,
            Status::Failed if shown.iter().any(|f| f.level == Level::Error) => continue,
            Status::Failed => "failed",
            Status::NotRun => "not run",
        };
        let error = unit
            .problems()
            .iter()
            .find(|d| d.severity == crate::Severity::Error);
        let finding = || findings.iter().find(|f| f.level == Level::Error);
        let cause = error
            .map(|d| d.cause.as_str())
            .or_else(|| finding().map(|f| f.message.as_str()))
            .unwrap_or("the tool gave no cause");
        writeln!(out, "{} {status}: {cause}", unit.name())?;
    }
    writeln!(out, "{}", verdict(&Summary::of(results), verb))
}

fn findings_text(out: &mut impl Write, results: &[UnitResult], max: usize) -> std::fmt::Result {
    let mut by_file: BTreeMap<&str, Vec<(&Finding, &str)>> = BTreeMap::new();
    let mut findings = results
        .iter()
        .flat_map(|r| r.findings().iter().map(move |f| (f, r.name())));
    for (finding, unit) in findings.by_ref().take(max) {
        let file = finding.file.as_deref().unwrap_or("(no file)");
        by_file.entry(file).or_default().push((finding, unit));
    }
    if by_file.is_empty() && max > 0 {
        return Ok(());
    }
    for (file, mut found) in by_file {
        found.sort_by_key(|(f, unit)| (f.line, f.column, f.level, *unit));
        writeln!(out, "{file}")?;
        for (f, unit) in found {
            let at = match (f.line, f.column) {
                (Some(l), Some(c)) => format!("{l}:{c}"),
                (Some(l), None) => l.to_string(),
                _ => "-".to_owned(),
            };
            let rule = f
                .rule
                .as_deref()
                .map_or(String::new(), |r| format!("  {r}"));
            writeln!(
                out,
                "  {at}  {}{rule}  {}  ({unit})",
                f.level.word(),
                f.message
            )?;
        }
    }
    if findings.next().is_some() {
        writeln!(
            out,
            "More findings omitted. Use --json for the full report."
        )?;
    }
    writeln!(out)
}

/// How many answers of a unit came from the cache mypy keeps between runs.
pub fn from_cache(modules: u64) -> String {
    format!("{modules} modules from its own cache")
}

/// A silent batch alongside a batch that named its files must not hide either count.
pub fn unknown_text(tool: &str, checked: usize, unknown: usize) -> String {
    if checked == 0 {
        format!(", {unknown} files, {tool} didn't say which it read")
    } else {
        format!(", {checked} files checked, {tool} didn't say which of {unknown} others it read")
    }
}

fn unit_line(r: &UnitResult) -> String {
    let tool = match &r.version {
        Some(v) => format!("{} {v}", r.tool),
        None => r.tool.clone(),
    };
    let mut files = if !r.unknown().is_empty() {
        unknown_text(r.tool(), r.checked(), r.unknown().len())
    } else if r.files() > 0 {
        format!(", {} files", r.checked())
    } else {
        String::new()
    };
    if r.cached > 0 {
        files.push_str(&format!(", {}", from_cache(r.cached as u64)));
    }
    if let Some(origin) = r.reused_from() {
        return format!("✓ {}  {tool}{files}, reused from {origin}", r.name);
    }
    match r.status() {
        Status::Passed => format!("✓ {}  {tool}{files}, {} ms", r.name, r.millis),
        Status::Failed => format!(
            "✗ {}  {tool}: {} error(s){files}, {} ms",
            r.name,
            r.errors(),
            r.millis
        ),
        Status::NotRun => format!("- {}  {tool}: not run, see the diagnostics", r.name),
    }
}

fn verdict(s: &Summary, verb: &str) -> String {
    let tail = format!(
        "{} check(s): {} passed, {} failed, {} not run; {} error(s), {} warning(s)",
        s.units, s.passed, s.failed, s.not_run, s.errors, s.warnings
    );
    match s.exit() {
        None => format!("{verb} passed — {tail}"),
        Some(ExitClass::Failed) => format!("{verb} failed — {tail}"),
        Some(_) => format!("{verb} could not run every check — {tail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::lint as code;

    fn finding(file: &str, line: u32, level: Level, message: &str) -> Finding {
        let mut f = Finding::new(level, message);
        f.file = Some(file.to_owned());
        f.line = Some(line);
        f.column = Some(1);
        f
    }

    fn results() -> Vec<UnitResult> {
        use crate::findings::result::{Evidence, Invocation, InvocationExit, Reported};

        let files = ["a.py".into(), "b.py".into(), "c.py".into(), "d.py".into()];
        let mut ruff = Evidence::files(UnitResult::new("api-ruff", "ruff"), &files);
        ruff.record_invocation(Invocation {
            unit: ("api-ruff", "ruff"),
            exit: InvocationExit::Findings,
            supplied: &files,
            reported: Reported::Files(&files),
            dependencies: &[],
            findings: vec![
                finding("b.py", 9, Level::Error, "late"),
                finding("a.py", 2, Level::Warning, "soft"),
            ],
        })
        .expect("ruff report");
        let ruff = ruff.finish();
        let files = ["b.py".into()];
        let mut mypy = Evidence::files(UnitResult::new("api-mypy", "mypy"), &files);
        mypy.record_invocation(Invocation {
            unit: ("api-mypy", "mypy"),
            exit: InvocationExit::Findings,
            supplied: &files,
            reported: Reported::Files(&files),
            dependencies: &[],
            findings: vec![finding("b.py", 1, Level::Error, "early")],
        })
        .expect("mypy report");
        let mypy = mypy.finish();
        let tsc = UnitResult::new("web-tsc", "tsc")
            .not_run(Diagnostic::error(&code::TOOL_MISSING, "no tsc"));
        vec![ruff, mypy, tsc]
    }

    #[test]
    fn a_unit_that_did_not_run_outweighs_a_failed_one() {
        let all = results();
        let s = Summary::of(&all);
        assert_eq!((s.passed, s.failed, s.not_run), (0, 2, 1));
        assert_eq!((s.errors, s.warnings, s.files), (2, 1, 5));
        assert_eq!(s.exit(), Some(ExitClass::CouldNotRun));
        assert_eq!(Summary::of(&all[..2]).exit(), Some(ExitClass::Failed));
        assert_eq!(Summary::of(&[]).exit(), None);
    }

    #[test]
    fn findings_are_grouped_by_file_in_line_order_across_units() {
        let text = text(&results(), "lint");
        let a = text.find("a.py\n").expect("a.py");
        let b = text.find("b.py\n").expect("b.py");
        let early = text.find("early").expect("early");
        let late = text.find("late").expect("late");
        assert!(a < b && b < early && early < late, "{text}");
        assert!(text.contains("  1:1  error  early  (api-mypy)"), "{text}");
        assert!(text.contains("- web-tsc  tsc: not run"), "{text}");
        assert!(text.ends_with("lint could not run every check — 3 check(s): 0 passed, 2 failed, 1 not run; 2 error(s), 1 warning(s)\n"), "{text}");
    }

    #[test]
    fn a_short_report_counts_every_finding_and_every_check_that_could_not_run() {
        let mut text = String::new();
        write_agent(&mut text, &results(), "lint", 1).unwrap();
        assert!(text.contains("api-ruff failed: late"), "{text}");
        assert!(text.contains("api-mypy failed: early"), "{text}");
        assert!(text.contains("web-tsc not run: no tsc"), "{text}");
        assert!(text.contains("soft"), "{text}");
        assert!(text.contains("More findings omitted"), "{text}");
        assert!(text.contains("lint could not run every check"), "{text}");
        assert!(
            text.contains("1 not run; 2 error(s), 1 warning(s)"),
            "{text}"
        );
    }

    #[test]
    fn each_problem_names_its_unit() {
        let p = problems(&results());
        assert_eq!(p.len(), 1);
        assert!(p[0].notes.iter().any(|n| n == "unit `web-tsc` (tsc)"));
    }
}
