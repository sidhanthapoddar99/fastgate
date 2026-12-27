//! What the target's processes add up to, in the shape the judge reads.

use super::Tally;
use fastgate_diag::Diagnostic;
use fastgate_run::Reported;
use fastgate_run::contract::{
    Executed, Filter, Listing, Report, RunEnd, SkipCounts, ToolObservation, judged_rows,
};

pub(super) fn stopped(fault: Diagnostic, faults: Vec<Diagnostic>) -> Executed {
    Executed::new(Listing::Unknown(fault), None, faults)
}

#[test]
fn native_database_retirement_fault_survives_an_empty_pytest_run() {
    use fastgate_diag::codes::run::REPORT_DISAGREES;
    let error = |cause| Diagnostic::error(&REPORT_DISAGREES, cause);
    let report = stopped(error("pytest failed"), vec![error("cleanup failed")]);
    assert!(matches!(report.inventory, Listing::Unknown(ref d) if d.cause == "pytest failed"));
    assert_eq!(report.faults[0].cause, "cleanup failed");
}

pub(super) fn executed(target: &str, filter: Option<&Filter>, tally: Tally<'_>) -> Executed {
    let mut rows = tally.rows.iter();
    let failed = rows.any(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut));
    let inventory = match filter {
        // Only a completed collection can miss. A start event alone says
        // nothing about an interpreter that died while configuring pytest.
        Some(filter)
            if tally.rows.is_empty()
                && tally.faults.is_empty()
                && !tally.killed
                && tally.version.is_some() =>
        {
            Listing::Missed(filter.missed(target))
        }
        _ => Listing::Cases(judged_rows(&tally.rows, filter, SkipCounts::ByName)),
    };
    // Each process's own exit was read against its own cases already, so this one says their sum.
    let end = RunEnd {
        exit: Some(i32::from(failed)),
        killed: tally.killed,
        no_cases: tally.rows.is_empty(),
        report: Report::Read(tally.rows),
        crashed: false,
    };
    let mut executed = Executed::new(inventory, Some(end), tally.faults);
    executed.built = tally.built;
    executed.warnings = tally.warnings;
    if let Some(version) = tally.version {
        executed.tool = ToolObservation::Read(version);
    }
    executed
}
