//! Tests that cannot run beside each other, such as two that write one file, in a project that
//! does not say so to CTest. Plain `ctest` runs one test at a time and passes them. So a test that
//! failed beside others runs once more alone before it counts as red, and what that shows is kept:
//! the next run keeps the test apart from its start.
//!
//! The tests that run apart run in a call of CTest of their own, one at a time, while the others
//! run in another call, when the project lets the two calls share nothing (`may_overlap`).
//! Beside the others they could meet the test they clash with, because of two such tests only the
//! one that failed is known. So a failure in either call that may be a clash runs once more alone
//! before it counts, as a failure beside others always does. Otherwise they run after the others.

use super::call::{Ended, Place, TESTS_FAILED};
use super::leftovers::Before;
use super::{CmakeRunner, failed};
use crate::clashes::{Clashes, Why};
use crate::sharing::paths::LINK;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::contract::{Report, ResultSink, RunEnd};
use fastgate_run::{CaseId, CaseResult, Reported};
use std::collections::BTreeSet;
use std::fs;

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
    ) -> fastgate_diag::Result<(RunEnd, Vec<Diagnostic>, Again)> {
        if place.width < 2 {
            let ended = self.call(place, chosen, 1, &mut |row| sink.case(row))?;
            return Ok((ended.end, Vec::new(), Again(false)));
        }
        // A second attempt may follow a failure, so it is not final yet.
        let mut held = Vec::new();
        let ran = self.parts(place, chosen, &mut held, sink);
        held.into_iter().for_each(|row| sink.case(row));
        let (end, cured, again) = ran?;
        let warnings = warning(place.ctx.target, &cured).into_iter().collect();
        Ok((end, warnings, again))
    }

    /// The tests that may run side by side, with or else followed by the ones that run apart, and
    /// then, one at a time, the ones that failed beside others. Gives the second attempts that
    /// passed of tests not known to clash before, and leaves the other failures of the first part
    /// in `held`.
    fn parts(
        &self,
        place: &Place<'_>,
        chosen: &BTreeSet<&CaseId>,
        held: &mut Vec<CaseResult>,
        sink: &mut dyn ResultSink,
    ) -> fastgate_diag::Result<(RunEnd, Vec<CaseResult>, Again)> {
        let Place { ctx, tests, .. } = *place;
        let link = place.built.dir.with_file_name(LINK);
        let places = [place.built.dir.as_path(), ctx.root, &link];
        let mut clashes = Clashes::load(&(self.builds)()?, ctx.target, tests, places);
        let known = chosen.iter().copied().filter(|id| clashes.has(id));
        let known = tests.with_bound(known.collect());
        let (apart, beside): (BTreeSet<&CaseId>, BTreeSet<&CaseId>) =
            chosen.iter().partition(|id| known.contains(*id));
        let folders = chosen.iter().filter_map(|id| tests.folder(id));
        let look = fastgate_base::trace::target_span("cmake_folders_look", ctx.target);
        let before = Before::look(&place.built.dir, folders);
        drop(look);
        let mut each = |row: CaseResult| match failed(&row) {
            true => held.push(row),
            false => sink.case(row),
        };
        // A test apart that a second attempt could not tell from another, that failed alone too,
        // or that lost beside the others in a call of its own too, keeps the old order: beside
        // others its failure would need a second attempt each run.
        let retried = apart
            .iter()
            .all(|id| tests.may_clash(id) && clashes.joins(id));
        let together = retried
            && !beside.is_empty()
            && !apart.is_empty()
            && tests.may_overlap(&apart, &beside);
        let (first, ran, mut alone) = match together {
            true => {
                let calls = [(&beside, place.width - 1), (&apart, 1)];
                let [first, early] = self.lanes(place, calls, &mut each)?;
                let ran: BTreeSet<_> = beside.union(&apart).copied().collect();
                (join(first, early), ran, BTreeSet::new())
            }
            false if beside.is_empty() => (Ended::of_nothing(), beside, apart.clone()),
            false => (
                self.call(place, &beside, place.width, &mut each)?,
                beside,
                apart.clone(),
            ),
        };
        let doubt = in_doubt(place, &ran, &first, &apart);
        alone.extend(&doubt);
        if alone.is_empty() || !first.is_whole() {
            if first.is_whole() {
                learn(&first, &apart, &mut clashes);
                save(ctx, &clashes);
            }
            return Ok((first.end, Vec::new(), Again(false)));
        }
        let clearing = fastgate_base::trace::target_span("cmake_clash_clear", ctx.target);
        clear(place, &before, &doubt, &alone);
        drop(clearing);
        let second = self.call(place, &alone, 1, &mut |row| {
            if !doubt.contains(&row.id) {
                sink.case(row);
            }
        })?;
        let (end, mut cured) = settle(&first, second, &doubt, &apart, &mut clashes);
        held.retain(|row| cured.iter().all(|cured| cured.id != row.id));
        cured.iter().for_each(|row| sink.case(row.clone()));
        save(ctx, &clashes);
        cured.retain(|row| !apart.contains(&row.id));
        Ok((end, cured, Again(!doubt.is_empty())))
    }
}

/// Whether a test that failed beside others ran again alone in this run, after the files the first
/// call left in its folder were removed, whatever its second result. Those files are then gone from
/// what the other tests' folders look like after the run, though a test may have read them.
pub(super) struct Again(
    #[cfg_attr(
        not(target_os = "linux"),
        expect(
            dead_code,
            reason = "only a test program's own pass reads it, on Linux"
        )
    )]
    pub bool,
);

/// Removes what the first call made in the folders of the tests `doubt` before they try again
/// alone with the others of `alone`, unless one of those may read what a test outside them left.
fn clear(place: &Place<'_>, before: &Before, doubt: &BTreeSet<&CaseId>, alone: &BTreeSet<&CaseId>) {
    let launcher = place.ctx.launcher;
    if doubt.is_empty() || place.tests.needs_others(alone) {
        return;
    }
    let folders = doubt
        .iter()
        .filter_map(|id| place.tests.folder(id))
        .collect();
    match before.clear(&folders) {
        Ok(gone) if gone.is_empty() => {}
        Ok(gone) => {
            let build = fs::canonicalize(&place.built.dir).unwrap_or_default();
            let names: Vec<_> = gone
                .iter()
                .map(|file| file.strip_prefix(&build).unwrap_or(file).display().to_string())
                .collect();
            let names = names.join(", ");
            launcher.note(&format!("removed what the first call made, before the second attempt: {names}"));
        }
        Err(why) => launcher.note(&format!(
            "what the first call made stays for the second attempt, as it could not be removed: {why}"
        )),
    }
}

fn save(ctx: &fastgate_run::contract::RunCtx<'_>, clashes: &Clashes<'_>) {
    if let Err(why) = clashes.save() {
        let text = format!("which tests run apart was not kept: {why}");
        ctx.launcher.note(&text);
    }
}

/// Two calls of CTest that ran at once, as one: every row, and the exit status that says most.
fn join(first: Ended, second: Ended) -> Ended {
    let exits = [first.end.exit, second.end.exit];
    // A fault of CTest says more than failed tests, and failed tests more than none.
    let rank = |exit: &i32| match *exit {
        0 => 0,
        TESTS_FAILED => 1,
        _ => 2,
    };
    let exit = match exits {
        [Some(a), Some(b)] => Some(if rank(&b) > rank(&a) { b } else { a }),
        _ => None,
    };
    let report = match (first.end.report, second.end.report) {
        (Report::Read(mut rows), Report::Read(more)) => {
            rows.extend(more);
            Report::Read(rows)
        }
        (Report::Read(_), other) | (other, _) => other,
    };
    let end = RunEnd {
        exit,
        killed: first.end.killed || second.end.killed,
        report,
        crashed: first.end.crashed || second.end.crashed,
        no_cases: first.end.no_cases && second.end.no_cases,
    };
    Ended {
        end,
        others_failed: first.others_failed || second.others_failed,
    }
}

/// A test apart that passed, in a call beside others, no longer runs apart for a failure of its own.
fn learn(first: &Ended, apart: &BTreeSet<&CaseId>, clashes: &mut Clashes<'_>) {
    let passed = first
        .rows()
        .iter()
        .filter(|row| row.reported == Reported::Passed);
    passed
        .filter(|row| apart.contains(&row.id))
        .for_each(|row| clashes.passed(&row.id));
}

/// The failed tests of `ran` that may only clash with another one. A test that ran into its time
/// limit is none, because a second attempt could take as long again. A test `apart` that failed
/// beside others always tries alone, because it always ran alone before.
fn in_doubt<'t>(
    place: &Place<'_>,
    ran: &BTreeSet<&'t CaseId>,
    first: &Ended,
    apart: &BTreeSet<&CaseId>,
) -> BTreeSet<&'t CaseId> {
    let failed = first.rows().iter();
    let failed = failed.filter(|row| row.reported == Reported::Failed);
    let failed: BTreeSet<_> = failed.map(|row| &row.id).collect();
    let doubt = ran.iter().copied();
    let doubt = doubt.filter(|id| failed.contains(id) && place.tests.may_clash(id));
    let (known, mut doubt): (BTreeSet<_>, BTreeSet<_>) = doubt.partition(|id| apart.contains(id));
    if ran.len() < 2 || !first.is_whole() {
        return BTreeSet::new();
    }
    let launcher = place.ctx.launcher;
    if doubt.len() > MOST {
        launcher.note(&format!(
            "{} tests failed beside others, too many to run each once more alone. If plain `ctest` \
             passes them, set `parallel = false` in the target",
            doubt.len()
        ));
        doubt.clear();
    }
    doubt.extend(known);
    if !doubt.is_empty() {
        let names = names(doubt.iter().copied());
        launcher.note(&format!("{names} failed beside others; once more, alone"));
    }
    doubt
}

/// Both calls as one, and the second attempts that passed. Each of those says it was no first
/// attempt, so no pass is kept from this run. Every other failure stays as it was first. `clashes`
/// learns what the tests showed alone.
fn settle(
    first: &Ended,
    second: Ended,
    doubt: &BTreeSet<&CaseId>,
    apart: &BTreeSet<&CaseId>,
    clashes: &mut Clashes<'_>,
) -> (RunEnd, Vec<CaseResult>) {
    learn(first, apart, clashes);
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
            // Apart, it met the test it clashes with in the other call.
            let why = match apart.contains(&row.id) {
                true => Why::Alone,
                false => Why::Clashes,
            };
            clashes.add(&row.id, why);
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
         fastgate runs them one at a time, apart from the others. Where tests share something, such as \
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
