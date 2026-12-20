//! What one native check run keeps of its units' findings.
//!
//! Each unit's report is capped where its tool runs, but a run keeps every unit's findings, and
//! copies of some, until it writes its report. So each result is charged here before the run keeps
//! it, by its findings and by the bytes they take in the report. A result that does not fit is kept
//! without its findings, as not run with FG9019, so memory never grows past what one report can
//! hold. A clean unit charges nothing, so it always fits.

use crate::frame::emit::JOB_REPORT_LIMIT;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::lint as code;
use fastgate_diag::findings::{Finding, Status, UnitResult};
use std::collections::BTreeMap;
use std::io;

/// The most findings a run keeps. A finding takes more memory than its text, so the count bounds
/// that overhead where many findings are short.
const FINDINGS: usize = 100_000;

pub(super) struct Retained {
    /// The bytes and findings a run keeps at most.
    limits: (usize, usize),
    bytes: usize,
    findings: usize,
    /// The status each unit kept without its findings had before.
    dropped: BTreeMap<String, Status>,
}

impl Retained {
    pub(super) fn new() -> Self {
        Self::with_limits(JOB_REPORT_LIMIT, FINDINGS)
    }

    fn with_limits(bytes: usize, findings: usize) -> Self {
        Self {
            limits: (bytes, findings),
            bytes,
            findings,
            dropped: BTreeMap::new(),
        }
    }

    /// `unit` as the run keeps it: itself while its findings fit what is left, else without them.
    pub(super) fn keep(&mut self, unit: UnitResult) -> UnitResult {
        match self.charge(&unit) {
            Ok(()) => unit,
            Err(why) => self.full(&unit, unit.name(), &why),
        }
    }

    /// A copy of `unit` under `name`, charged as a result of its own before it is made.
    pub(super) fn copy(&mut self, unit: &UnitResult, name: &str) -> UnitResult {
        match self.charge(unit) {
            Ok(()) => unit.clone().reported_as(name),
            Err(why) => self.full(unit, name, &why),
        }
    }

    /// The status `unit` had before the run kept it without its findings, else its own.
    pub(super) fn status(&self, unit: &UnitResult) -> Status {
        self.dropped
            .get(unit.name())
            .copied()
            .unwrap_or(unit.status())
    }

    /// Whether the run kept `unit` without the findings its check reported.
    pub(super) fn dropped_findings(&self, unit: &UnitResult) -> bool {
        self.dropped
            .get(unit.name())
            .is_some_and(|status| *status != Status::NotRun)
    }

    fn charge(&mut self, unit: &UnitResult) -> Result<(), String> {
        let found = unit.findings();
        if found.is_empty() {
            return Ok(());
        }
        let bytes = size(found);
        if found.len() > self.findings || bytes > self.bytes {
            return Err(format!(
                "{} findings ({}) do not fit in what is left of the run's report: room for {} more \
                 findings and {}; the run keeps at most {} findings and {}",
                found.len(),
                fastgate_base::format::bytes(bytes as u64),
                self.findings,
                fastgate_base::format::bytes(self.bytes as u64),
                self.limits.1,
                fastgate_base::format::bytes(self.limits.0 as u64),
            ));
        }
        self.findings -= found.len();
        self.bytes -= bytes;
        Ok(())
    }

    fn full(&mut self, unit: &UnitResult, name: &str, why: &str) -> UnitResult {
        self.dropped.insert(name.to_owned(), unit.status());
        UnitResult::new(name, unit.tool()).not_run(Diagnostic::error(
            &code::REPORT_FULL,
            format!("{name}: {why}"),
        ))
    }
}

/// The bytes `findings` take in the report, as JSON.
fn size(findings: &[Finding]) -> usize {
    let mut counter = Counter(0);
    for finding in findings {
        // Counting never fails, and a finding always serializes.
        let _ = serde_json::to_writer(&mut counter, finding);
    }
    counter.0
}

struct Counter(usize);

impl io::Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::findings::Level;
    use fastgate_diag::findings::result::Evidence;

    fn failed(name: &str, count: usize) -> UnitResult {
        let found = (0..count).map(|_| Finding::new(Level::Error, "unused"));
        Evidence::native_failure(UnitResult::new(name, "ruff"), found.collect())
            .expect("error findings")
            .finish()
    }

    #[test]
    fn a_clean_unit_always_fits_and_a_copy_is_charged_before_it_is_made() {
        let mut retained = Retained::with_limits(1 << 20, 3);
        let first = retained.keep(failed("a", 2));
        assert_eq!(first.findings().len(), 2);
        let clean = retained.keep(UnitResult::new("b", "ruff"));
        assert!(clean.problems().is_empty());
        let copy = retained.copy(&first, "twin");
        assert_eq!(copy.status(), Status::NotRun);
        assert_eq!(copy.name(), "twin");
        assert!(copy.findings().is_empty());
        assert_eq!(retained.status(&copy), Status::Failed);
        assert!(retained.dropped_findings(&copy));
        assert_eq!(retained.status(&first), Status::Failed);
        assert!(!retained.dropped_findings(&first));
        assert_eq!(retained.keep(failed("c", 1)).findings().len(), 1);
    }

    #[test]
    fn the_byte_limit_counts_the_report_json() {
        let one = size(failed("a", 1).findings());
        let mut retained = Retained::with_limits(one * 2, 100);
        assert_eq!(retained.keep(failed("a", 2)).findings().len(), 2);
        let full = retained.keep(failed("b", 1));
        assert_eq!(full.problems()[0].code.id, "FG9019");
        let cause = &full.problems()[0].cause;
        assert!(cause.starts_with("b: 1 findings"), "{cause}");
    }
}
