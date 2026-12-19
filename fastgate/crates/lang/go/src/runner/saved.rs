//! A run that lets Go answer from its saved results, and what becomes of each answer.

use super::{Ran, command::Options, go_test, results::Results, selection::Selection};
use crate::{listed, trust::Trust, wide::Wide};
use fastgate_run::contract::{ResultSink, RunCtx};
use fastgate_run::process::Ended;
use std::time::{Duration, Instant};

/// Runs the tests and lets Go answer from its saved results, then runs again each package whose
/// answer does not stand.
pub(super) fn run(
    ctx: &RunCtx<'_>,
    options: &Options,
    selection: &Selection,
    (trust, only_source): (Trust, bool),
    (results, sink): (&mut Results, &mut dyn ResultSink),
) -> fastgate_diag::Result<Ran> {
    let started = Instant::now();
    let argv = options.test(selection, Some(&trust));
    let (end, wide) = match super::cached_list(ctx, &selection.packages, listed::ALL) {
        Some(printed) => {
            let wide = Wide::read(&printed);
            let end = go_test(ctx, options, &argv, ctx.target_cap(), results, sink);
            (end, wide)
        }
        None => {
            // The question costs the run no time of its own: Go builds meanwhile.
            let (end, wide) = std::thread::scope(|scope| {
                let wide = scope.spawn(|| ask(ctx, options, &selection.packages));
                let end = go_test(ctx, options, &argv, ctx.target_cap(), results, sink);
                (end, wide.join())
            });
            (
                end,
                wide.unwrap_or_else(|_| Err("the packages could not be read".into())),
            )
        }
    };
    let end = end?;
    let stopped = end.exit.is_none() || end.killed;
    look_again(ctx, trust, stopped || results.saved());
    let again = withdrawn(ctx, only_source, results, &wide);
    results.settle(sink);
    let left = ctx.run.timeout.saturating_sub(started.elapsed());
    if again.is_empty() || stopped || left == Duration::ZERO {
        return Ok(Ran { end, again });
    }
    ctx.launcher.freeze()?;
    let argv = options.test(&selection.only(&again), None);
    let second = go_test(ctx, options, &argv, Some(left), results, sink)?;
    Ok(Ran {
        end: both(&end, second),
        again,
    })
}

/// The end of two processes as one: the worse exit, and no exit when the second has none.
fn both(first: &Ended, second: Ended) -> Ended {
    Ended {
        exit: second
            .exit
            .max(first.exit.filter(|_| second.exit.is_some())),
        wall: first.wall + second.wall,
        ..second
    }
}

/// Compares the module's files with how they were before the tests ran.
fn look_again(ctx: &RunCtx<'_>, trust: Trust, saved: bool) {
    match trust.finish(saved) {
        Ok(None) => {}
        Ok(Some(file)) => ctx.launcher.note(&format!(
            "{file} changed while the tests ran, so the next run answers no package from a saved \
             result"
        )),
        Err(why) => ctx
            .launcher
            .note(&format!("the files could not be compared: {why}")),
    }
}

/// Takes back each saved result that does not stand and names its package, with why in the log. A
/// case over its budget is measured again, because the machine may have been over-full when Go
/// saved its time. With `only_source`, Go's answer for a wide package says that no source it is
/// built from changed, and the change holds nothing else that it reads, so the package rests.
fn withdrawn(
    ctx: &RunCtx<'_>,
    only_source: bool,
    results: &mut Results,
    wide: &Result<Wide, String>,
) -> Vec<String> {
    if let Err(why) = wide {
        ctx.launcher.note(&format!(
            "no saved result counts, because what the tests are built from is not known: {why}"
        ));
    }
    let rests = |wide: &Wide, package: &str| {
        only_source && wide.reads_no_other_source(package) && results.answers_a_case(package)
    };
    let again: Vec<_> = results
        .replayed()
        .filter_map(|(package, slowest)| {
            let why = match wide {
                Err(_) => "it is not known what its tests read".to_owned(),
                Ok(wide) => match wide.why(package).filter(|_| !rests(wide, package)) {
                    Some(why) => format!("its tests can read what Go does not see: {why}"),
                    None if ctx.run.budget.is_some_and(|budget| slowest > budget) => {
                        "its saved time is over the budget".to_owned()
                    }
                    None => return None,
                },
            };
            Some((package.to_owned(), why))
        })
        .collect();
    for (package, why) in &again {
        ctx.launcher
            .note(&format!("{package} runs again, because {why}"));
        results.withdraw(package);
    }
    let rested =
        results.rest(|package| wide.as_ref().is_ok_and(|wide| wide.why(package).is_some()));
    if !rested.is_empty() {
        ctx.launcher.note(&format!(
            "{} of its packages that can start programs rested, because the change holds only Go source \
             that they are not built from: {}",
            rested.len(),
            rested.join(", ")
        ));
    }
    again.into_iter().map(|(package, _)| package).collect()
}

/// Asks Go what the test programs of `packages` are built from.
fn ask(ctx: &RunCtx<'_>, options: &Options, packages: &[String]) -> Result<Wide, String> {
    let mut printed = String::new();
    let ended = super::list(ctx, options, packages, listed::IMPORTS, |line| {
        printed.push_str(line);
        printed.push('\n');
    })
    .map_err(|fault| fault.cause)?;
    match ended.exit {
        Some(0) => Wide::read(&printed),
        exit => Err(format!("`go list` ended with exit {exit:?}")),
    }
}
