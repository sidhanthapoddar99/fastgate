//! What one unit's run produced: its status, its findings and how much of it the cache answered.

use crate::finding::{Finding, Level};
use fast_gate_diag::{Diagnostic, ExitClass, Severity};
use serde::Serialize;

/// One unit's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    /// The tool ran on every file and reported no error.
    Passed,
    /// The tool reported at least one error.
    Failed,
    /// The tool could not run, or its report could not be read: nothing is known.
    NotRun,
}

/// What one unit's run produced.
#[derive(Debug, Clone, Serialize)]
pub struct UnitResult {
    pub name: String,
    /// The checker that ran: an outside tool's name, such as `ruff`, or fast-gate's own.
    pub tool: String,
    pub status: Status,
    /// The version the tool reported, once read.
    pub version: Option<String>,
    /// Every finding, sorted by file, line and column.
    pub findings: Vec<Finding>,
    /// The files the unit covers, for a tool that is given files.
    pub files: usize,
    /// The files given to the tool in this run.
    pub checked: usize,
    /// The files whose result came from the cache.
    pub cached: usize,
    pub millis: u64,
    /// Why the unit did not run, and the cache's warnings.
    #[serde(skip)]
    pub problems: Vec<Diagnostic>,
}

impl UnitResult {
    pub fn new(name: &str, tool: &str) -> Self {
        Self {
            name: name.to_owned(),
            tool: tool.to_owned(),
            status: Status::Passed,
            version: None,
            findings: Vec::new(),
            files: 0,
            checked: 0,
            cached: 0,
            millis: 0,
            problems: Vec::new(),
        }
    }

    /// The unit as not run, for `problem`.
    pub fn not_run(mut self, problem: Diagnostic) -> Self {
        self.problems.push(problem);
        self.status = Status::NotRun;
        self
    }

    /// Sets the status from the problems and findings: not run when a problem stops it, failed on
    /// an error finding, passed otherwise.
    pub fn judged(mut self) -> Self {
        self.findings.sort_by(|a, b| {
            (&a.file, a.line, a.column, a.level).cmp(&(&b.file, b.line, b.column, b.level))
        });
        let stopped = self
            .problems
            .iter()
            .any(|d| d.severity == Severity::Error && d.code.exit != ExitClass::Failed);
        self.status = if stopped {
            Status::NotRun
        } else if self.errors() > 0 {
            Status::Failed
        } else {
            Status::Passed
        };
        self
    }

    pub fn errors(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.level == Level::Error)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_diag::codes::lint as code;

    #[test]
    fn a_problem_beats_a_finding_and_an_error_beats_a_warning() {
        let mut r = UnitResult::new("u", "ruff");
        r.findings.push(Finding::new(Level::Warning, "w"));
        assert_eq!(r.clone().judged().status, Status::Passed);
        r.findings.push(Finding::new(Level::Error, "e"));
        assert_eq!(r.clone().judged().status, Status::Failed);
        r.problems.push(Diagnostic::warning(&code::CACHE, "c"));
        assert_eq!(
            r.clone().judged().status,
            Status::Failed,
            "a cache warning stops nothing"
        );
        r.problems.push(Diagnostic::error(&code::TOOL_OUTPUT, "o"));
        assert_eq!(r.judged().status, Status::NotRun);
    }
}
