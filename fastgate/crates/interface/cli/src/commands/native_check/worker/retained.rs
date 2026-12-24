//! What one native check run keeps of its units' findings.
//!
//! Each unit's report is capped where its tool runs, but a run keeps every unit's findings, and
//! copies of some, until it writes its report. So each result is charged here before the run keeps
//! it, by its findings and by the bytes they take where the report is written. A result that does
//! not fit is shown without its findings, as not run with FG9019, so memory never grows past what
//! one report can hold. FG9019 is for display only: the cache still settles the unit, and every
//! copy of it, by what its check proved. A clean unit charges nothing, so it always fits.

use crate::frame::emit::JOB_REPORT_LIMIT;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::lint as code;
use fastgate_diag::findings::{Finding, Status, UnitResult};
use fastgate_run::verdict::TargetStatus;
use fastgate_run::verdict_cache::Checked;
use serde::Serialize;
use serde::ser::SerializeSeq;
use std::collections::BTreeMap;
use std::io;

/// The most findings a run keeps. A finding takes more memory than its text, so the count bounds
/// that overhead where many findings are short.
const FINDINGS: usize = 100_000;

/// The report bytes a run's findings may take. The rest of the report, such as each unit's covered
/// paths and the diagnostics, keeps the other half.
const BYTES: usize = JOB_REPORT_LIMIT / 2;

/// How deep the gate's report writes a finding, the deepest place one is written: its rungs, a
/// rung, its details, their units, a unit and its findings. Each level indents every line.
const DEPTH: usize = 7;

pub(super) struct Retained {
    /// The bytes and findings a run keeps at most.
    limits: (usize, usize),
    bytes: usize,
    findings: usize,
    /// What each unit shown without its findings had before, by the name it is shown under.
    dropped: BTreeMap<String, Dropped>,
}

/// What a unit shown without its findings had been.
#[derive(Clone, Copy)]
struct Dropped {
    status: Status,
    /// What its check proved, as the cache settles it.
    verdict: TargetStatus,
}

impl Retained {
    pub(super) fn new() -> Self {
        Self::with_limits(BYTES, FINDINGS)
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

    /// A copy of `unit` under `name`, charged as a result of its own before it is made. The copy of
    /// a unit shown without its findings carries what that unit had been.
    pub(super) fn copy(&mut self, unit: &UnitResult, name: &str) -> UnitResult {
        if let Some(dropped) = self.dropped.get(unit.name()).copied() {
            self.dropped.insert(name.to_owned(), dropped);
            return unit.clone().reported_as(name);
        }
        match self.charge(unit) {
            Ok(()) => unit.clone().reported_as(name),
            Err(why) => self.full(unit, name, &why),
        }
    }

    /// The status `unit` had before it was shown without its findings, else its own.
    pub(super) fn status(&self, unit: &UnitResult) -> Status {
        self.dropped
            .get(unit.name())
            .map_or(unit.status(), |dropped| dropped.status)
    }

    /// What the fresh check of `unit` proved, as the cache settles it, also when it is shown
    /// without its findings.
    pub(super) fn checked(&self, unit: &UnitResult) -> Checked {
        match self.dropped.get(unit.name()) {
            Some(dropped) => Checked {
                status: dropped.verdict,
                coverage: None,
            },
            None => super::reuse::checked(unit),
        }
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
        let dropped = Dropped {
            status: unit.status(),
            verdict: super::reuse::checked(unit).status,
        };
        self.dropped.insert(name.to_owned(), dropped);
        UnitResult::new(name, unit.tool()).not_run(Diagnostic::error(
            &code::REPORT_FULL,
            format!("{name}: {why}"),
        ))
    }
}

/// The bytes `findings` take in the report as it is written: indented JSON at [`DEPTH`], each on
/// its own line after the comma that parts it from the one before. Only a unit with findings is
/// sized.
fn size(findings: &[Finding]) -> usize {
    let wrapper = written(&()) - "null".len();
    let line = ",\n".len() + "  ".len() * DEPTH;
    let each = |finding| written(finding) - wrapper + line;
    // A list with findings also closes on a line of its own.
    let close = "\n".len() + "  ".len() * (DEPTH - 1);
    findings.iter().map(each).sum::<usize>() + close
}

/// The bytes `value` takes as indented JSON at [`DEPTH`], inside that many one-item arrays, which
/// indent it as the report's own levels do.
fn written(value: &impl Serialize) -> usize {
    let mut counter = Counter(0);
    // Counting never fails, and a finding always serializes.
    let _ = serde_json::to_writer_pretty(&mut counter, &Nested(DEPTH, value));
    counter.0
}

struct Nested<'a, T>(usize, &'a T);

impl<T: Serialize> Serialize for Nested<'_, T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self(depth, value) = *self;
        if depth == 0 {
            return value.serialize(serializer);
        }
        let mut seq = serializer.serialize_seq(Some(1))?;
        seq.serialize_element(&Nested(depth - 1, value))?;
        seq.end()
    }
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
        assert_eq!(retained.checked(&copy).status, TargetStatus::Failed);
        assert_eq!(retained.status(&first), Status::Failed);
        assert_eq!(retained.checked(&first).status, TargetStatus::Failed);
        assert_eq!(retained.keep(failed("c", 1)).findings().len(), 1);
    }

    #[test]
    fn a_failure_kept_without_its_findings_still_settles_as_failed() {
        // A sampled check whose failure arrives after other units filled the report must still
        // contradict the stored pass it checks, or the cache keeps that pass.
        let mut retained = Retained::with_limits(1 << 20, 1);
        retained.keep(failed("earlier", 1));
        let late = retained.keep(failed("sampled", 1));
        assert_eq!(late.status(), Status::NotRun);
        let checked = retained.checked(&late);
        assert_eq!(checked.status, TargetStatus::Failed);
        assert!(checked.coverage.is_none());
    }

    #[test]
    fn the_twin_of_a_failure_kept_without_its_findings_settles_as_failed_too() {
        // The twin's pass is kept under its own name, so the source's verdict goes with the copy.
        let mut retained = Retained::with_limits(1 << 20, 1);
        retained.keep(failed("earlier", 1));
        let source = retained.keep(failed("source", 1));
        let twin = retained.copy(&source, "twin");
        assert_eq!(twin.name(), "twin");
        assert_eq!(retained.checked(&twin).status, TargetStatus::Failed);
        assert_eq!(retained.status(&twin), Status::Failed);
    }

    #[test]
    fn a_clean_unit_settles_as_its_own_check() {
        let mut retained = Retained::with_limits(1 << 20, 1);
        retained.keep(failed("earlier", 1));
        let clean =
            retained.keep(UnitResult::new("clean", "ruff").from_pass("r", Default::default()));
        assert_eq!(retained.checked(&clean).status, TargetStatus::Passed);
    }

    #[test]
    fn findings_are_sized_as_the_gate_writes_them() {
        // The gate writes its report indented, with each finding deep inside it, so the bytes a
        // finding takes there are what the limit counts.
        let found = failed("a", 50).findings().to_vec();
        let gate = |found: &[Finding]| {
            let unit = serde_json::json!({ "name": "a", "findings": found });
            let details = serde_json::json!({ "units": [unit] });
            let rung = serde_json::json!({ "name": "lint", "details": details });
            serde_json::to_string_pretty(&serde_json::json!({ "rungs": [rung] })).expect("json")
        };
        let added = gate(&found).len() - gate(&[]).len();
        let counted = size(&found);
        assert!(counted >= added, "counted {counted}, written {added}");
        assert!(
            counted - added <= found.len(),
            "counted {counted}, written {added}"
        );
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
