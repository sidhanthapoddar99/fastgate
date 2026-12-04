//! Additional Cargo evidence for tests that nextest cannot run.

use crate::case::Reported;
use crate::contract::{
    Executed, Filter, Listing, Report, ResultSink, RunCtx, Runner, ToolObservation,
};
use crate::session::Phase;
use fastgate_config::Nextest;
use fastgate_diag::{Diagnostic, codes::run as code};

pub(super) fn enabled(settings: &Nextest, filter: Option<&Filter>) -> bool {
    settings.presubmit.is_none()
        && settings.build.targets.is_default()
        && match filter {
            Some(Filter::Case(id)) => is_doc(id),
            _ => true,
        }
}

pub(crate) fn is_doc(id: &crate::CaseId) -> bool {
    id.group()
        .is_some_and(|group| group.starts_with(crate::cargo_test::AUTOMATIC_DOCTEST_PREFIX))
}

pub(super) fn run(
    settings: &Nextest,
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    phase: &mut Phase,
    sink: &mut dyn ResultSink,
    width: u32,
) -> Executed {
    let mut cargo = crate::cargo_test::doctests(settings);
    cargo.threads = std::num::NonZeroU32::new(width);
    crate::cargo_test::CargoTestRunner::automatic_docs(&cargo).execute(ctx, filter, phase, sink)
}

pub(super) fn inventory(
    settings: &Nextest,
    ctx: &RunCtx<'_>,
) -> fastgate_diag::Result<Vec<crate::CaseId>> {
    let cargo = crate::cargo_test::doctests(settings);
    crate::cargo_test::CargoTestRunner::automatic_docs(&cargo).inventory(ctx)
}

/// A clean native result, including a verified miss, can be followed by the doctest pass.
pub(super) fn can_append(native: &Executed) -> bool {
    native.faults.is_empty()
        && matches!(native.tool, ToolObservation::Read(_))
        && matches!(native.inventory, Listing::Cases(_))
        && native.end.as_ref().is_some_and(|end| {
            !end.killed
                && !end.crashed
                && match &end.report {
                    Report::Read(_) => true,
                    Report::Missing => end.no_cases,
                    Report::Unreadable(_) => false,
                }
        })
}

/// Merge the two inventories and reports, once each producer's exit has been checked against
/// its own rows. A later result cannot make an earlier contradiction disappear.
pub(super) fn append(ctx: &RunCtx<'_>, native: &mut Executed, mut docs: Executed) {
    native.faults.append(&mut docs.faults);
    native.warnings.append(&mut docs.warnings);
    let Listing::Cases(mut doc_ids) = docs.inventory else {
        match docs.inventory {
            Listing::Unknown(why) | Listing::Unbuilt(why) | Listing::Missed(why) => {
                native.faults.push(why)
            }
            Listing::Cases(_) => unreachable!(),
        }
        return;
    };
    if let ToolObservation::Failed(why) = docs.tool {
        native.faults.push(why);
    }
    let Listing::Cases(native_ids) = &mut native.inventory else {
        unreachable!()
    };
    native_ids.append(&mut doc_ids);
    let native_end = native.end.as_mut().expect("a native result has an end");
    let docs_end = docs.end.expect("a Cargo inventory has an end");
    for (runner, end) in [("nextest", &*native_end), ("Cargo doctests", &docs_end)] {
        if !end.killed && !end.crashed && !agrees(end) {
            native.faults.push(Diagnostic::error(
                &code::EXIT_DISAGREES,
                format!(
                    "target `{}`: {runner} exited {:?}, which disagrees with its own cases",
                    ctx.target, end.exit
                ),
            ));
        }
    }
    let mut doc_rows = match docs_end.report {
        Report::Read(rows) => rows,
        _ => unreachable!("Cargo reports its cases through the harness"),
    };
    match &mut native_end.report {
        Report::Read(rows) => rows.append(&mut doc_rows),
        Report::Missing if native_end.no_cases => native_end.report = Report::Read(doc_rows),
        _ => {}
    }
    if native_end.no_cases || (native_end.exit == Some(0) && docs_end.exit != Some(0)) {
        native_end.exit = docs_end.exit;
    }
    native_end.killed |= docs_end.killed;
    native_end.crashed |= docs_end.crashed;
    native_end.no_cases &= docs_end.no_cases;
}

fn agrees(end: &crate::contract::RunEnd) -> bool {
    let failed = end
        .report
        .rows()
        .into_iter()
        .flatten()
        .any(|row| matches!(row.reported, Reported::Failed | Reported::TimedOut));
    match end.exit {
        Some(0) => !failed,
        Some(100 | 101) => failed,
        Some(4) => end.no_cases && !failed,
        _ => false,
    }
}
