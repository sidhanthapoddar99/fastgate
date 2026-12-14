//! What a target's `go test` runs add up to. Go's exit is checked against each package's end, and
//! each package's end against its cases.

use super::Ran;
use super::command::Options;
use super::results::Results;
use super::selection::missed;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{Executed, Filter, Listing, Report, RunCtx, RunEnd};
use fastgate_run::{CaseId, Reported};
use std::collections::BTreeSet;

pub(super) fn executed(
    ctx: &RunCtx<'_>,
    filter: Option<&Filter>,
    options: &Options,
    results: Results,
    ran: fastgate_diag::Result<Ran>,
) -> Executed {
    let warnings = warnings(ctx.target, options, &results);
    let mut executed = match ran {
        Ok(ran) => ended(ctx, filter, results, &ran),
        Err(fault) => Executed::stopped(*fault),
    };
    executed.warnings = warnings;
    executed
}

fn ended(ctx: &RunCtx<'_>, filter: Option<&Filter>, results: Results, ran: &Ran) -> Executed {
    let mut faults = faults(ctx.target, &results, ran);
    let unbuilt = unbuilt(ctx, &results);
    // Go's exit tells a failed build and a failed test apart by nothing. When no test failed, the
    // exit is the build's, which has a fault of its own.
    let mut rows = results.rows.iter();
    let tests_failed = rows.any(|row| row.reported == Reported::Failed);
    let exit = match ran.end.exit {
        Some(1) if unbuilt.is_some() && faults.is_empty() && !tests_failed => Some(0),
        exit => exit,
    };
    let nothing_ran = results.cases.is_empty() && faults.is_empty() && !ran.end.killed;
    let inventory = match (unbuilt, filter) {
        (Some(why), _) if nothing_ran => Listing::Unbuilt(why),
        (None, Some(filter)) if nothing_ran => Listing::Missed(missed(ctx.target, filter)),
        (unbuilt, _) => {
            faults.extend(unbuilt);
            Listing::Cases(judged(filter, &results))
        }
    };
    let end = RunEnd {
        exit,
        killed: ran.end.killed,
        report: Report::Read(results.rows),
        crashed: ran.end.exit.is_none() && !ran.end.killed,
        no_cases: false,
    };
    Executed::new(inventory, Some(end), faults)
}

/// The cases that must give a result. One that skips itself is counted apart, unless the run asks
/// for it by name, because then nothing else proves what was asked.
fn judged(filter: Option<&Filter>, results: &Results) -> Vec<CaseId> {
    let by_name = matches!(filter, Some(Filter::Case(_)));
    let skipped: BTreeSet<_> = results
        .rows
        .iter()
        .filter(|row| row.reported == Reported::Skipped && !by_name)
        .map(|row| &row.id)
        .collect();
    let cases = results.cases.iter();
    cases.filter(|id| !skipped.contains(id)).cloned().collect()
}

/// What Go said of a build that failed.
fn unbuilt(ctx: &RunCtx<'_>, results: &Results) -> Option<Diagnostic> {
    results.packages.build_failed.then(|| {
        let failure = Diagnostic::error(
            &code::TARGET_FAILED,
            format!("target `{}`: Go could not build its tests", ctx.target),
        );
        results
            .packages
            .explain(&|text| ctx.launcher.redact(text), failure)
    })
}

/// Each way the runs contradict themselves.
fn faults(target: &str, results: &Results, ran: &Ran) -> Vec<Diagnostic> {
    let mut faults = Vec::new();
    if let Some(why) = &results.fault {
        faults.push(Diagnostic::error(&code::REPORT_DISAGREES, why.clone()));
    }
    let again = ran.again.iter().map(String::as_str);
    if ran.end.exit == Some(0)
        && let Err(why) = results.packages.complete(again)
    {
        faults.push(Diagnostic::error(&code::REPORT_DISAGREES, why));
    }
    if let Some(name) = results.unexplained_failure() {
        faults.push(Diagnostic::error(
            &code::EXIT_DISAGREES,
            format!("target `{target}`: Go package {name} failed without a failed case"),
        ));
    }
    faults
}

/// What limits the cases that ran, without making the run wrong.
fn warnings(target: &str, options: &Options, results: &Results) -> Vec<Diagnostic> {
    let overruled = options.overruled().map(|flag| {
        Diagnostic::warning(
            &code::FOREIGN_KEY,
            format!(
                "target `{target}`: `-{flag}` in GOFLAGS has no effect, because a target runs all \
                 its cases; name one with `--case` or some with `--filter`"
            ),
        )
    });
    let silent = results.silent.first().map(|first| {
        let more = results.silent.len() - 1;
        let more = match more {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        Diagnostic::warning(
            &code::NO_TESTS,
            format!(
                "target `{target}`: Go package {first}{more} passed and ran no case, as when its \
                 `TestMain` exits by itself"
            ),
        )
    });
    let cut = results.cut.first().map(|first| {
        let more = match results.cut.len() - 1 {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        Diagnostic::warning(
            &code::NOT_RUN,
            format!(
                "target `{target}`: a crash ended a test program, so `{first}`{more} gave no result"
            ),
        )
    });
    overruled.into_iter().chain(silent).chain(cut).collect()
}
