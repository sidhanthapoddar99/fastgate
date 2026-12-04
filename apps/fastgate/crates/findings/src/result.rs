//! Compute a unit's verdict from the files it covered and the findings it received.

use crate::finding::{Finding, Level};
use fastgate_diag::{Diagnostic, ExitClass, Severity, codes::lint};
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
/// use fastgate_findings::UnitResult;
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
    pub millis: u64,
    #[serde(skip)]
    covered_paths: BTreeSet<String>,
    #[serde(skip)]
    input_witness: BTreeSet<String>,
    #[serde(skip)]
    problems: Vec<Diagnostic>,
}

impl UnitResult {
    /// Credit a stored pass after its record was verified for the current checkout. The record's
    /// covered paths become this result's coverage, so its checked count must name exactly that
    /// many paths; a record whose count and set disagree is refused rather than trusted.
    pub fn from_verified_pass(
        name: &str,
        tool: &str,
        version: &str,
        files: usize,
        checked: usize,
        covered_paths: BTreeSet<String>,
    ) -> Option<Self> {
        if checked != covered_paths.len() {
            return None;
        }
        let mut pass = Self::from_counted_pass(name, tool, version, files, checked)?;
        pass.covered_paths = covered_paths;
        Some(pass)
    }

    /// Credit a stored pass whose record keeps counts only. It proves the verdict but not which
    /// sources were checked, so it covers no path under the gate's coverage rule.
    pub fn from_counted_pass(
        name: &str,
        tool: &str,
        version: &str,
        files: usize,
        checked: usize,
    ) -> Option<Self> {
        (checked > 0 && checked <= files).then(|| Self {
            status: Status::Passed,
            version: Some(version.to_owned()),
            files,
            checked,
            ..Self::new(name, tool)
        })
    }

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
            covered_paths: BTreeSet::new(),
            input_witness: BTreeSet::new(),
            problems: Vec::new(),
        }
    }

    pub fn not_run(mut self, problem: Diagnostic) -> Self {
        self.problems.push(problem);
        self.status = Status::NotRun;
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Reports the same checked evidence under another name without charging its execution again.
    /// The caller must have verified that both names select the same invocation.
    pub fn reported_as(mut self, name: &str) -> Self {
        self.name = name.to_owned();
        self.millis = 0;
        self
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

    /// The source paths this invocation, or the stored pass it was credited from, proved it
    /// checked. A pass stored with counts only supplies none.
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

/// Evidence is owned by the unit it measures. Each requested input needs a check or exclusion.
pub struct Evidence {
    unit: UnitResult,
    expected: BTreeSet<String>,
    answered: BTreeSet<String>,
    checked: BTreeSet<String>,
    findings: Vec<Finding>,
    problems: Vec<Diagnostic>,
    kind: EvidenceKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EvidenceKind {
    NativeSources,
    TestScan,
    ConfigurationError,
    NativeFailure,
}

impl Evidence {
    pub fn files(unit: UnitResult, paths: &[String]) -> Self {
        Self::new(unit, paths, EvidenceKind::NativeSources)
    }

    /// The built-in test-code scan can find no tests after examining all of its candidates.
    pub fn test_scan(paths: &[String]) -> Self {
        Self::new(
            UnitResult::new("test-code", "fastgate"),
            paths,
            EvidenceKind::TestScan,
        )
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
        let mut evidence = Self::new(unit, &[], EvidenceKind::NativeFailure);
        evidence.findings = findings;
        Ok(evidence)
    }

    fn new(unit: UnitResult, paths: &[String], kind: EvidenceKind) -> Self {
        Self {
            unit,
            expected: paths.iter().cloned().collect(),
            answered: BTreeSet::new(),
            checked: BTreeSet::new(),
            findings: Vec::new(),
            problems: Vec::new(),
            kind,
        }
    }

    /// Records a completed invocation, with no implicit exclusions.
    pub fn record(
        &mut self,
        files: &[String],
        checked: &[String],
        findings: Vec<Finding>,
    ) -> Result<(), &'static str> {
        self.record_with_exclusions(files, checked, &[], findings)
    }

    /// Records exclusions individually after native coverage evidence established them.
    pub fn record_with_exclusions(
        &mut self,
        files: &[String],
        checked: &[String],
        excluded: &[String],
        findings: Vec<Finding>,
    ) -> Result<(), &'static str> {
        if self.kind != EvidenceKind::TestScan {
            return Err("external coverage needs a verified invocation");
        }
        self.observe(files, checked, excluded, &[], findings)
    }

    /// A tool batch needs checked operands and a native exit that agrees with its findings.
    pub fn record_invocation(&mut self, invocation: Invocation<'_>) -> Result<(), &'static str> {
        if invocation.unit != (self.unit.name(), self.unit.tool()) {
            return Err("the invocation belongs to another unit");
        }
        let errors = invocation.findings.iter().any(|f| f.level == Level::Error);
        if self.kind != EvidenceKind::NativeSources
            || errors != (invocation.exit == InvocationExit::Findings)
        {
            return Err("the invocation exit disagrees with the unit or findings");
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
    ) -> Result<(), &'static str> {
        let batch: BTreeSet<_> = files.iter().map(String::as_str).collect();
        let observed: BTreeSet<_> = checked.iter().chain(excluded).map(String::as_str).collect();
        if batch.len() != files.len()
            || !batch
                .iter()
                .all(|f| self.expected.contains(*f) && !self.answered.contains(*f))
            || observed.len() != checked.len() + excluded.len()
            || observed != batch
        {
            return Err("a batch contains an unexpected, repeated, or unaccounted input");
        }
        let visible: BTreeSet<_> = checked
            .iter()
            .chain(dependencies)
            .map(String::as_str)
            .collect();
        if findings
            .iter()
            .filter_map(|f| f.file.as_deref())
            .any(|p| !visible.contains(p))
        {
            return Err("a finding names a file outside the verified inputs");
        }
        self.answered.extend(files.iter().cloned());
        self.checked.extend(checked.iter().cloned());
        self.findings.extend(findings);
        Ok(())
    }

    pub fn problem(&mut self, problem: Diagnostic) {
        self.problems.push(problem);
    }

    pub fn witness(&mut self, paths: impl IntoIterator<Item = String>) {
        self.unit.input_witness.extend(paths);
    }

    pub fn finish(self) -> UnitResult {
        let mut unit = self.unit;
        unit.status = Status::NotRun;
        unit.files = if self.kind == EvidenceKind::TestScan {
            self.checked.len()
        } else {
            self.expected.len()
        };
        unit.checked = self.checked.len();
        unit.covered_paths = self.checked;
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
        if self.kind == EvidenceKind::NativeSources && unit.checked == 0 {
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
