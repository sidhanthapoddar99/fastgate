//! What the checks of one rung came to together, and the lines that say how far a tool looked.

use crate::findings::result::{Status, UnitResult};
use crate::{Diagnostic, ExitClass};

/// The exit class that the results claim: could not run when any unit did not run, because what it
/// would have found is unknown; failed on a failed unit; `None` when all passed.
pub fn exit(results: &[UnitResult]) -> Option<ExitClass> {
    let any = |status| results.iter().any(|unit| unit.status() == status);
    if any(Status::NotRun) {
        Some(ExitClass::CouldNotRun)
    } else if any(Status::Failed) {
        Some(ExitClass::Failed)
    } else {
        None
    }
}

/// Every unit's problems, each noting its unit, for the run's diagnostics.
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codes::lint as code;
    use crate::findings::finding::{Finding, Level};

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
        assert_eq!(exit(&all), Some(ExitClass::CouldNotRun));
        assert_eq!(exit(&all[..2]), Some(ExitClass::Failed));
        assert_eq!(exit(&[]), None);
    }

    #[test]
    fn each_problem_names_its_unit() {
        let p = problems(&results());
        assert_eq!(p.len(), 1);
        assert!(p[0].notes.iter().any(|n| n == "unit `web-tsc` (tsc)"));
    }
}
