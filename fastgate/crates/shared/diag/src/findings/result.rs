//! Compute a unit's verdict from the files it covered and the findings it received.

use super::finding::{Finding, Level};
use crate::{Diagnostic, ExitClass, Severity, codes::lint};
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

impl Status {
    /// The word a unit's report gives the status, the one serde writes.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::NotRun => "not-run",
        }
    }
}

/// A finished verdict and its report. Its evidence and verdict cannot be changed separately.
///
/// ```compile_fail
/// use fastgate_diag::findings::UnitResult;
/// let _ = UnitResult::new("unit", "checker").complete();
/// ```
#[derive(Debug, Clone, Serialize)]
pub struct UnitResult {
    pub(crate) name: String,
    pub(crate) tool: String,
    status: Status,
    pub version: Option<String>,
    findings: Vec<Finding>,
    files: usize,
    checked: usize,
    /// How many modules mypy took from the cache it keeps between runs, the standard library's
    /// among them.
    #[serde(skip_serializing_if = "is_zero")]
    pub cached: usize,
    /// The run whose pass answered the unit, so nothing of it ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    reused: Option<Reused>,
    /// Whether a pass was looked up and kept, and why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache: Option<serde_json::Value>,
    /// What it worked on and what its result rests on, as a target's row says it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub proof: Option<serde_json::Value>,
    pub millis: u64,
    /// How long its commands waited until the machine had room for them, which `millis` leaves out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_wait: Option<crate::room::Room>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_build_guard: Option<Box<crate::StaleBuildGuard>>,
    /// The Cargo build folder that another build held first, so `millis` counts that wait.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waited_for_build_in: Option<String>,
    #[serde(skip)]
    covered_paths: BTreeSet<String>,
    #[serde(skip)]
    input_witness: BTreeSet<String>,
    #[serde(skip)]
    problems: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Serialize)]
struct Reused {
    origin: String,
}

fn is_zero(count: &usize) -> bool {
    *count == 0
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
            cached: 0,
            reused: None,
            cache: None,
            proof: None,
            millis: 0,
            start_wait: None,
            stale_build_guard: None,
            waited_for_build_in: None,
            covered_paths: BTreeSet::new(),
            input_witness: BTreeSet::new(),
            problems: Vec::new(),
        }
    }

    /// The result of a check that the pass of run `origin` answers, which covered `covered` and
    /// found nothing.
    pub fn from_pass(mut self, origin: &str, covered: BTreeSet<String>) -> Self {
        self.status = Status::Passed;
        self.files = covered.len();
        self.checked = covered.len();
        self.covered_paths = covered;
        self.reused = Some(Reused {
            origin: origin.to_owned(),
        });
        self
    }

    /// The run whose pass answered the unit, when nothing of it ran.
    pub fn reused_from(&self) -> Option<&str> {
        self.reused.as_ref().map(|reused| reused.origin.as_str())
    }

    pub fn not_run(mut self, problem: Diagnostic) -> Self {
        self.problems.push(problem);
        self.status = Status::NotRun;
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn tool(&self) -> &str {
        &self.tool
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

    /// The source paths this invocation proved it checked.
    pub fn covered_paths(&self) -> &BTreeSet<String> {
        &self.covered_paths
    }

    /// Inputs independently reported by the checker, including files outside source coverage.
    pub fn input_witness(&self) -> &BTreeSet<String> {
        &self.input_witness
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

/// The native tool's verified exit meaning.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvocationExit {
    Clean,
    Findings,
}

/// Coverage and findings from a tool invocation or a set of checked chunks.
pub struct Invocation<'a> {
    pub unit: (&'a str, &'a str),
    pub exit: InvocationExit,
    pub supplied: &'a [String],
    pub checked: &'a [String],
    pub excluded: &'a [String],
    pub dependencies: &'a [String],
    pub findings: Vec<Finding>,
}

/// Why the tool's evidence cannot be used. Keep a reported name separate until it is masked.
#[derive(Debug)]
pub enum BatchError {
    Invalid(&'static str),
    Outside(String),
}

/// Evidence is owned by the unit it measures. Each requested input needs a check or exclusion.
pub struct Evidence {
    unit: UnitResult,
    expected: BTreeSet<String>,
    answered: BTreeSet<String>,
    checked: BTreeSet<String>,
    findings: Vec<Finding>,
    kind: EvidenceKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EvidenceKind {
    NativeSources,
    ConfigurationError,
    NativeFailure,
}

impl Evidence {
    pub fn files(unit: UnitResult, paths: &[String]) -> Self {
        Self::new(unit, paths, EvidenceKind::NativeSources)
    }

    /// A native config error prevented the tool from constructing its program.
    /// It can fail the unit without claiming any source was checked.
    pub fn configuration_error(
        unit: UnitResult,
        configs: &BTreeSet<String>,
        findings: Vec<Finding>,
    ) -> Result<Self, &'static str> {
        if !findings.iter().any(|finding| finding.level == Level::Error)
            || findings.iter().any(|finding| {
                finding
                    .file
                    .as_ref()
                    .is_none_or(|file| !configs.contains(file))
            })
        {
            return Err("a configuration failure needs findings on verified config files");
        }
        let mut evidence = Self::new(unit, &[], EvidenceKind::ConfigurationError);
        evidence.findings = findings;
        Ok(evidence)
    }

    /// A native command failed with diagnostics before it could certify full coverage.
    pub fn native_failure(unit: UnitResult, findings: Vec<Finding>) -> Result<Self, &'static str> {
        if !findings.iter().any(|finding| finding.level == Level::Error) {
            return Err("a failed native command needs an error diagnostic");
        }
        Ok(Self::outside_batch(unit, findings))
    }

    /// The report proves a failure in this project, but its count cannot prove source coverage.
    pub fn outside_batch(unit: UnitResult, findings: Vec<Finding>) -> Self {
        let mut evidence = Self::new(unit, &[], EvidenceKind::NativeFailure);
        evidence.findings = findings;
        evidence
    }

    fn new(unit: UnitResult, paths: &[String], kind: EvidenceKind) -> Self {
        Self {
            unit,
            expected: paths.iter().cloned().collect(),
            answered: BTreeSet::new(),
            checked: BTreeSet::new(),
            findings: Vec::new(),
            kind,
        }
    }

    /// A tool batch needs checked operands and a native exit that agrees with its findings.
    pub fn record_invocation(&mut self, invocation: Invocation<'_>) -> Result<(), BatchError> {
        if invocation.unit != (self.unit.name(), self.unit.tool()) {
            return Err(BatchError::Invalid(
                "the invocation belongs to another unit",
            ));
        }
        let errors = invocation.findings.iter().any(|f| f.level == Level::Error);
        if self.kind != EvidenceKind::NativeSources
            || errors != (invocation.exit == InvocationExit::Findings)
        {
            return Err(BatchError::Invalid(
                "the invocation exit disagrees with the unit or findings",
            ));
        }
        self.observe(
            invocation.supplied,
            invocation.checked,
            invocation.excluded,
            invocation.dependencies,
            invocation.findings,
        )
    }

    fn observe(
        &mut self,
        files: &[String],
        checked: &[String],
        excluded: &[String],
        dependencies: &[String],
        findings: Vec<Finding>,
    ) -> Result<(), BatchError> {
        let batch: BTreeSet<_> = files.iter().map(String::as_str).collect();
        let observed: BTreeSet<_> = checked.iter().chain(excluded).map(String::as_str).collect();
        if batch.len() != files.len()
            || !batch
                .iter()
                .all(|f| self.expected.contains(*f) && !self.answered.contains(*f))
            || observed.len() != checked.len() + excluded.len()
            || observed != batch
        {
            return Err(BatchError::Invalid(
                "a batch contains an unexpected, repeated, or unaccounted input",
            ));
        }
        findings_fit(checked, dependencies, None, &findings, |_| false)?;
        self.answered.extend(files.iter().cloned());
        self.checked.extend(checked.iter().cloned());
        self.findings.extend(findings);
        Ok(())
    }

    pub fn witness(&mut self, paths: impl IntoIterator<Item = String>) {
        self.unit.input_witness.extend(paths);
    }

    pub fn stale_build_guard(&mut self, guard: crate::StaleBuildGuard) {
        self.unit.stale_build_guard = Some(Box::new(guard));
    }

    pub fn finish(self) -> UnitResult {
        let mut unit = self.unit;
        unit.status = Status::NotRun;
        unit.files = self.expected.len();
        unit.checked = self.checked.len();
        unit.covered_paths = self.checked;
        unit.findings = self.findings;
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
        if self.kind == EvidenceKind::NativeSources && unit.checked == 0 {
            return unit.not_run(Diagnostic::error(
                &lint::NO_FILES,
                "the tool checked no file",
            ));
        }
        unit.status = if self.kind == EvidenceKind::NativeFailure || unit.errors() > 0 {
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

/// Whether all named files are verified inputs. An extra project file can fail the check,
/// but cannot certify any of its inputs. Reject the whole report if even one name is unverified.
pub fn findings_fit(
    files: &[String],
    dependencies: &[String],
    checked: Option<usize>,
    found: &[Finding],
    in_project: impl Fn(&str) -> bool,
) -> Result<bool, BatchError> {
    if found.is_empty() {
        return Ok(true);
    }
    let paths: BTreeSet<_> = files
        .iter()
        .chain(dependencies)
        .map(String::as_str)
        .collect();
    let named: BTreeSet<_> = found.iter().filter_map(|f| f.file.as_deref()).collect();
    if checked.is_some_and(|count| count < named.len()) {
        return Err(BatchError::Invalid(
            "the tool named more files with findings than it checked",
        ));
    }
    let mut fits = true;
    for file in named.difference(&paths) {
        if !in_project(file) {
            return Err(BatchError::Outside((*file).to_owned()));
        }
        fits = false;
    }
    Ok(fits)
}
