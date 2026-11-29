//! What the lint, format and typecheck commands share about their results: the totals, the exit
//! code, the findings as text grouped by file, and why each unit that did not run did not.

use crate::finding::{Finding, Level};
use crate::result::{Status, UnitResult};
use fast_gate_diag::{Diagnostic, ExitClass};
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
    /// The files whose result came from the cache.
    pub cached: usize,
}

impl Summary {
    pub fn of(results: &[UnitResult]) -> Self {
        let mut s = Self {
            units: results.len(),
            ..Self::default()
        };
        for r in results {
            match r.status {
                Status::Passed => s.passed += 1,
                Status::Failed => s.failed += 1,
                Status::NotRun => s.not_run += 1,
            }
            s.errors += r.errors();
            s.warnings += r
                .findings
                .iter()
                .filter(|f| f.level == Level::Warning)
                .count();
            s.files += r.files;
            s.cached += r.cached;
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
            r.problems.iter().map(|d| {
                d.clone()
                    .note(format!("unit `{}` ({})", r.name, r.tool.name()))
            })
        })
        .collect()
}

/// The results for a person: the findings grouped by file, then one line per unit, then the
/// verdict. `verb` names the command, such as `lint`.
pub fn text(results: &[UnitResult], verb: &str) -> String {
    let mut out = findings_text(results);
    if !out.is_empty() {
        out.push('\n');
    }
    for r in results {
        let _ = writeln!(out, "{}", unit_line(r));
    }
    let _ = writeln!(out, "{}", verdict(&Summary::of(results), verb));
    out
}

fn findings_text(results: &[UnitResult]) -> String {
    let mut by_file: BTreeMap<&str, Vec<(&Finding, &str)>> = BTreeMap::new();
    for r in results {
        for f in &r.findings {
            let file = f.file.as_deref().unwrap_or("(no file)");
            by_file.entry(file).or_default().push((f, &r.name));
        }
    }
    let mut out = String::new();
    for (file, mut found) in by_file {
        found.sort_by_key(|(f, unit)| (f.line, f.column, f.level, *unit));
        let _ = writeln!(out, "{file}");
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
            let _ = writeln!(
                out,
                "  {at}  {}{rule}  {}  ({unit})",
                f.level.word(),
                f.message
            );
        }
    }
    out
}

fn unit_line(r: &UnitResult) -> String {
    let tool = match &r.version {
        Some(v) => format!("{} {v}", r.tool.name()),
        None => r.tool.name().to_owned(),
    };
    let files = if r.files > 0 {
        format!(", {} files, {} from the cache", r.files, r.cached)
    } else {
        String::new()
    };
    match r.status {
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
        "{} unit(s): {} passed, {} failed, {} not run; {} error(s), {} warning(s)",
        s.units, s.passed, s.failed, s.not_run, s.errors, s.warnings
    );
    match s.exit() {
        None => format!("{verb} passed — {tail}"),
        Some(ExitClass::Failed) => format!("{verb} failed — {tail}"),
        Some(_) => format!("{verb} could not run every unit — {tail}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::Tool;
    use fast_gate_diag::codes::lint as code;

    fn finding(file: &str, line: u32, level: Level, message: &str) -> Finding {
        let mut f = Finding::new(level, message);
        f.file = Some(file.to_owned());
        f.line = Some(line);
        f.column = Some(1);
        f
    }

    fn results() -> Vec<UnitResult> {
        let mut ruff = UnitResult::new("api-ruff", Tool::Ruff);
        ruff.version = Some("0.17.6".into());
        ruff.files = 4;
        ruff.cached = 3;
        ruff.findings.push(finding("b.py", 9, Level::Error, "late"));
        ruff.findings
            .push(finding("a.py", 2, Level::Warning, "soft"));
        let ruff = ruff.judged();
        let mut mypy = UnitResult::new("api-mypy", Tool::Mypy);
        mypy.version = Some("2.4.1".into());
        mypy.findings
            .push(finding("b.py", 1, Level::Error, "early"));
        let mypy = mypy.judged();
        let tsc = UnitResult::new("web-tsc", Tool::Tsc)
            .not_run(Diagnostic::error(&code::TOOL_MISSING, "no tsc"));
        vec![ruff, mypy, tsc]
    }

    #[test]
    fn a_unit_that_did_not_run_outweighs_a_failed_one() {
        let all = results();
        let s = Summary::of(&all);
        assert_eq!((s.passed, s.failed, s.not_run), (0, 2, 1));
        assert_eq!((s.errors, s.warnings, s.files, s.cached), (2, 1, 4, 3));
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
        assert!(text.ends_with("lint could not run every unit — 3 unit(s): 0 passed, 2 failed, 1 not run; 2 error(s), 1 warning(s)\n"), "{text}");
    }

    #[test]
    fn each_problem_names_its_unit() {
        let p = problems(&results());
        assert_eq!(p.len(), 1);
        assert!(p[0].notes.iter().any(|n| n == "unit `web-tsc` (tsc)"));
    }
}
