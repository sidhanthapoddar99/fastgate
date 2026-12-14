//! Tests that cannot run beside each other, such as two that write one file, in a project that
//! does not say so to CTest. Plain `ctest` runs one test at a time and passes them. So a test that
//! failed beside others runs once more alone before it counts as red, and what that shows is kept:
//! the next run keeps the test apart from its start.
//!
//! The tests that run apart run after all the others. Beside them they could meet the test they
//! clash with, because of two such tests only the one that failed is known.

use super::call::{Ended, Place};
use super::{CmakeRunner, failed};
use crate::clashes::{Clashes, Why};
use crate::sharing::paths::LINK;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{Report, ResultSink, RunEnd};
use fastgate_run::{CaseId, CaseResult, Reported};
use std::collections::BTreeSet;

/// A run with more failures than this looks at none of them again. So many tests seldom clash and
/// often share one true fault, and one after another they could take longer than the whole run.
const MOST: usize = 20;

impl CmakeRunner<'_> {
    /// Runs the tests `chosen`, and gives each result to the sink once it is final.
    pub(super) fn run(
        &self,
        place: &Place<'_>,
        chosen: &BTreeSet<&CaseId>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<(RunEnd, Vec<Diagnostic>)> {
        if place.width < 2 {
            let ended = self.call(place, chosen, 1, &mut |row| sink.case(row))?;
            return Ok((ended.end, Vec::new()));
        }
        // A second attempt may follow a failure, so it is not final yet.
        let mut held = Vec::new();
        let ran = self.parts(place, chosen, &mut held, sink);
        held.into_iter().for_each(|row| sink.case(row));
        let (end, cured) = ran?;
        Ok((end, warning(place.ctx.target, &cured).into_iter().collect()))
    }

    /// The tests that may run side by side, and then, one at a time, the ones that run apart and
    /// the ones that failed beside others. Gives the second attempts that passed, and leaves the
    /// other failures of the first part in `held`.
    fn parts(
        &self,
        place: &Place<'_>,
        chosen: &BTreeSet<&CaseId>,
        held: &mut Vec<CaseResult>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<(RunEnd, Vec<CaseResult>)> {
        let Place { ctx, tests, .. } = *place;
        let link = place.built.dir.with_file_name(LINK);
        let places = [place.built.dir.as_path(), ctx.root, &link];
        let mut clashes = Clashes::load(&(self.builds)()?, ctx.target, tests, places);
        let known = chosen.iter().copied().filter(|id| clashes.has(id));
        let known = tests.with_bound(known.collect());
        let (mut alone, beside): (BTreeSet<_>, BTreeSet<_>) =
            chosen.iter().partition(|id| known.contains(*id));
        let first = match beside.is_empty() {
            true => Ended::of_nothing(),
            false => self.call(place, &beside, place.width, &mut |row| match failed(&row) {
                true => held.push(row),
                false => sink.case(row),
            })?,
        };
        let doubt = in_doubt(place, &beside, &first);
        alone.extend(&doubt);
        if alone.is_empty() || !first.is_whole() {
            return Ok((first.end, Vec::new()));
        }
        let second = self.call(place, &alone, 1, &mut |row| {
            if !doubt.contains(&row.id) {
                sink.case(row);
            }
        })?;
        let (end, cured) = settle(&first, second, &doubt, &mut clashes);
        held.retain(|row| cured.iter().all(|cured| cured.id != row.id));
        cured.iter().for_each(|row| sink.case(row.clone()));
        if let Err(why) = clashes.save() {
            let text = format!("which tests run apart was not kept: {why}");
            ctx.launcher.note(&text);
        }
        Ok((end, cured))
    }
}

/// The failed tests of `beside` that may only clash with another one. A test that ran into its time
/// limit is none, because a second attempt could take as long again.
fn in_doubt<'t>(
    place: &Place<'_>,
    beside: &BTreeSet<&'t CaseId>,
    first: &Ended,
) -> BTreeSet<&'t CaseId> {
    let failed = first.rows().iter();
    let failed = failed.filter(|row| row.reported == Reported::Failed);
    let failed: BTreeSet<_> = failed.map(|row| &row.id).collect();
    let doubt = beside.iter().copied();
    let doubt = doubt.filter(|id| failed.contains(id) && place.tests.may_clash(id));
    let doubt: BTreeSet<_> = doubt.collect();
    if doubt.is_empty() || beside.len() < 2 || !first.is_whole() {
        return BTreeSet::new();
    }
    let launcher = place.ctx.launcher;
    if doubt.len() > MOST {
        launcher.note(&format!(
            "{} tests failed beside others, too many to run each once more alone. If plain `ctest` \
             passes them, set `threads = 1` in the target",
            doubt.len()
        ));
        return BTreeSet::new();
    }
    let names = names(doubt.iter().copied());
    launcher.note(&format!("{names} failed beside others; once more, alone"));
    doubt
}

/// Both calls as one, and the second attempts that passed. Each of those says it was no first
/// attempt, so no pass is kept from this run. Every other failure stays as it was first. `clashes`
/// learns what the tests showed alone.
fn settle(
    first: &Ended,
    second: Ended,
    doubt: &BTreeSet<&CaseId>,
    clashes: &mut Clashes<'_>,
) -> (RunEnd, Vec<CaseResult>) {
    // A failed clean-up or a stopped CTest leaves open whether a test passes alone.
    let sound = second.is_whole() && !second.others_failed;
    let mut cured: Vec<CaseResult> = Vec::new();
    let mut rows = first.rows().to_vec();
    for row in second.rows() {
        let passed = row.reported == Reported::Passed;
        if !doubt.contains(&row.id) {
            rows.push(row.clone());
            if passed {
                clashes.passed(&row.id);
            }
        } else if passed && sound {
            clashes.add(&row.id, Why::Clashes);
            let mut row = row.clone();
            row.retries = Some(1);
            rows.retain(|first| first.id != row.id);
            rows.push(row.clone());
            cured.push(row);
        } else if failed(row) {
            clashes.add(&row.id, Why::Fails);
        }
    }
    let ends = [first, &second];
    let exits = match rows.iter().any(failed) {
        true => ends.map(|ended| ended.end.exit.unwrap_or_default()),
        false => ends.map(Ended::unexplained),
    };
    let exit = exits.into_iter().find(|exit| *exit != 0);
    let mut end = second.end;
    end.exit = end.exit.map(|_| exit.unwrap_or_default());
    if let Report::Read(all) = &mut end.report {
        *all = rows;
    }
    (end, cured)
}

fn warning(target: &str, cured: &[CaseResult]) -> Option<Diagnostic> {
    let names = names(cured.iter().map(|row| &row.id));
    let text = format!(
        "target `{target}`: {names} failed beside other tests and passed alone, so from now on \
         fastgate runs them after the others, one at a time. Where tests share something, such as \
         a file, set `RESOURCE_LOCK` or `RUN_SERIAL` on them in CMake"
    );
    (!cured.is_empty()).then(|| Diagnostic::warning(&code::FLAKY_CASE, text))
}

fn names<'i>(ids: impl Iterator<Item = &'i CaseId>) -> String {
    let names: Vec<_> = ids.map(|id| format!("`{id}`")).collect();
    names.join(", ")
}

#[cfg(test)]
mod tests;
