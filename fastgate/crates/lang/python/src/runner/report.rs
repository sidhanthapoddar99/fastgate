//! What the target's processes add up to, in the shape the judge reads.

use super::Tally;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::Reported;
use fastgate_run::contract::{Executed, Filter, Listing, Report, RunEnd, ToolObservation};

pub(super) fn executed(target: &str, filter: Option<&Filter>, mut tally: Tally<'_>) -> Executed {
    let mut rows = tally.rows.iter();
    let failed = rows.any(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut));
    let inventory = match filter {
        // A filter that takes no case is the one miss that another target's match may excuse, and
        // the plugin's own word for it adds nothing.
        Some(filter) if tally.rows.is_empty() && !tally.killed && tally.version.is_some() => {
            tally.faults.clear();
            let (flag, text) = (filter.flag(), filter.text());
            let why = format!("target `{target}`: {flag} `{text}` matches none of its cases");
            Listing::Missed(Diagnostic::error(&code::FILTER_MATCHES_NOTHING, why))
        }
        _ => {
            // A case that skips itself is counted apart, unless the run asks for it by name,
            // because then nothing else proves what was asked.
            let by_name = matches!(filter, Some(Filter::Case(_)));
            let rows = tally
                .rows
                .iter()
                .filter(|row| by_name || row.reported != Reported::Skipped);
            Listing::Cases(rows.map(|row| row.id.clone()).collect())
        }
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
    executed.warnings = tally.warnings;
    if let Some(version) = tally.version {
        executed.tool = ToolObservation::Read(version);
    }
    executed
}
