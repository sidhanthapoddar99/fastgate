//! Compute a unit's verdict from the files it covered and the findings it received.

use crate::finding::{Finding, Level};
use fast_gate_diag::{Diagnostic, ExitClass, Severity, codes::lint};
use serde::Serialize;
use std::collections::BTreeSet;

/// One unit's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Status {
    Passed,
    Failed,
    NotRun,
}

/// A finished verdict and its report. Its evidence and verdict cannot be changed separately.
///
/// ```compile_fail
/// use fast_gate_findings::UnitResult;
/// let _ = UnitResult::new("unit", "checker").complete();
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct UnitResult {
    pub name: String,
    pub tool: String,
    status: Status,
    pub version: Option<String>,
    findings: Vec<Finding>,
    files: usize,
    checked: usize,
    pub millis: u64,
    #[serde(skip)]
    problems: Vec<Diagnostic>,
}

impl UnitResult {
    pub fn new(name: &str, tool: &str) -> Self {
        Self {
            name: name.to_owned(),
            tool: tool.to_owned(),
            status: Status::NotRun,
            version: None,
            findings: Vec::new(),
            files: 0,
            checked: 0,
            millis: 0,
            problems: Vec::new(),
        }
    }

    pub fn not_run(mut self, problem: Diagnostic) -> Self {
        self.problems.push(problem);
        self.status = Status::NotRun;
        self
    }

    pub fn status(&self) -> Status {
        self.status
    }

    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    pub fn files(&self) -> usize {
        self.files
    }

    pub fn checked(&self) -> usize {
        self.checked
    }

    pub fn problems(&self) -> &[Diagnostic] {
        &self.problems
    }

    pub fn errors(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.level == Level::Error)
            .count()
    }
}

/// Whether zero observations can be a normal result of a completed scan.
#[derive(Clone, Copy)]
pub enum Requirement {
    /// An outside checker needs at least one checked file.
    Files,
    /// A scan can fully examine the candidates and find no test files to measure.
    Scan,
}

/// Coverage from actual invocations or reads. Each requested input must be accounted for once.
pub struct Evidence {
    expected: BTreeSet<String>,
    answered: BTreeSet<String>,
    checked: usize,
    findings: Vec<Finding>,
    problems: Vec<Diagnostic>,
    requirement: Requirement,
}

impl Evidence {
    pub fn new(paths: &[String], requirement: Requirement) -> Self {
        Self {
            expected: paths.iter().cloned().collect(),
            answered: BTreeSet::new(),
            checked: 0,
            findings: Vec::new(),
            problems: Vec::new(),
            requirement,
        }
    }

    /// Records the accepted report on these supplied files and its proved count.
    pub fn record(
        &mut self,
        files: &[String],
        checked: &[String],
        findings: Vec<Finding>,
    ) -> Result<(), &'static str> {
        let batch: BTreeSet<_> = files.iter().map(String::as_str).collect();
        let observed: BTreeSet<_> = checked.iter().map(String::as_str).collect();
        if batch.len() != files.len()
            || !batch
                .iter()
                .all(|f| self.expected.contains(*f) && !self.answered.contains(*f))
            || observed.len() != checked.len()
            || !observed.is_subset(&batch)
        {
            return Err("a batch contains an unexpected or repeated input");
        }
        findings_fit(checked, checked.len(), &findings)?;
        self.answered.extend(files.iter().cloned());
        self.checked += observed.len();
        self.findings.extend(findings);
        Ok(())
    }

    pub fn problem(&mut self, problem: Diagnostic) {
        self.problems.push(problem);
    }

    pub fn finish(self, mut unit: UnitResult) -> UnitResult {
        unit.status = Status::NotRun;
        unit.files = match self.requirement {
            Requirement::Files => self.expected.len(),
            Requirement::Scan => self.checked,
        };
        unit.checked = self.checked;
        unit.findings = self.findings;
        unit.problems.extend(self.problems);
        unit.findings.sort_by(|a, b| {
            (&a.file, a.line, a.column, a.level).cmp(&(&b.file, b.line, b.column, b.level))
        });
        if unit.problems.iter().any(stopping) {
            return unit;
        }
        if self.answered != self.expected {
            return unit.not_run(Diagnostic::error(
                &lint::TOOL_OUTPUT,
                "the report did not account for all supplied files",
            ));
        }
        if matches!(self.requirement, Requirement::Files) && self.checked == 0 {
            return unit.not_run(Diagnostic::error(
                &lint::NO_FILES,
                "the tool checked no file",
            ));
        }
        unit.status = if unit.errors() > 0 {
            Status::Failed
        } else {
            Status::Passed
        };
        unit
    }
}

fn stopping(problem: &Diagnostic) -> bool {
    problem.severity == Severity::Error && problem.code.exit != ExitClass::Failed
}

pub fn findings_fit(
    files: &[String],
    checked: usize,
    found: &[Finding],
) -> Result<(), &'static str> {
    let paths: BTreeSet<&str> = files.iter().map(String::as_str).collect();
    let named: BTreeSet<&str> = found.iter().filter_map(|f| f.file.as_deref()).collect();
    if !named.is_subset(&paths) {
        return Err("a finding names a file outside the supplied batch");
    }
    if checked < named.len() || checked > paths.len() {
        return Err("the reported count disagrees with the supplied files or findings");
    }
    Ok(())
}
