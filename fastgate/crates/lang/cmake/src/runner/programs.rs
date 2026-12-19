//! A test whose program the build linked keeps its pass, without running, while the program's key
//! holds: its bytes, the libraries the system's loader finds for it, its working folder, the files
//! its command names, what the reads table promises it reads in the checkout, its definition and
//! the target's settings. Only a test that the reads table vouches for, by a `[cmake]` entry named
//! like its program or `"*"`, because a program may start other programs and load libraries that
//! no word of its command names. Any other test runs as before.

mod changed;
mod facts;
mod loader;
mod named;
mod places;

use super::apart::Again;
use super::call::Place;
use crate::folder::PASSES;
use fastgate_reuse::program::{Facts, Files, Key, Look, Mode, Passes, storable};
use fastgate_run::{CaseId, CaseResult, Replay, Reported};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// What one run decided for its programs before CTest ran.
pub(super) struct Decided {
    passes: Passes,
    /// The key each looked-at test runs under, and whether it runs to check a kept pass.
    keys: BTreeMap<CaseId, (Key, bool)>,
    /// The facts of each looked-at test before CTest ran, and the files of their working folders.
    before: BTreeMap<CaseId, Facts>,
    folders: BTreeMap<String, Files>,
}

/// Takes each test whose kept pass answers out of `chosen`, and gives its passing row.
pub(super) fn decide(
    place: &Place<'_>,
    chosen: &mut BTreeSet<&CaseId>,
) -> (Option<Decided>, Vec<CaseResult>) {
    let Some(programs) = place.ctx.programs else {
        return (None, Vec::new());
    };
    let dir = passes_dir(place);
    let ids: Vec<CaseId> = chosen.iter().map(|id| (*id).clone()).collect();
    let Some(facts::Gathered {
        found,
        unnamed,
        folders,
    }) = facts::gather(place, &dir, &ids)
    else {
        return (None, Vec::new());
    };
    crate::folder::unnamed::keep(&dir, &unnamed);
    let passes = Passes::open(&dir);
    let (mut keys, mut rows, mut before) = (BTreeMap::new(), Vec::new(), BTreeMap::new());
    let mut not = BTreeMap::<String, usize>::new();
    for (id, facts) in found {
        let facts = match facts {
            Ok(facts) => facts,
            Err(why) => {
                *not.entry(why).or_default() += 1;
                continue;
            }
        };
        let key = facts.key();
        match passes.look(&key, programs.mode, &mut || programs.draw()) {
            Look::Kept => {
                chosen.remove(&id);
                rows.push(kept(id, place.ctx.run.budget));
            }
            look => {
                keys.insert(id.clone(), (key, look == Look::Check));
                before.insert(id, facts);
            }
        }
    }
    let checked = keys.values().filter(|(_, check)| *check).count();
    place
        .ctx
        .launcher
        .note(&told(programs.mode, rows.len(), checked, &not));
    let decided = Decided {
        passes,
        keys,
        before,
        folders,
    };
    (Some(decided), rows)
}

/// After CTest ran: stores the pass of each test that passed on its first attempt while its key
/// held, and drops the kept pass of each test that ran to check it and did not pass. A run in which
/// any test ran a second time stores nothing: before that attempt the files the first call left in
/// the working folders are removed, so the folders after the run no longer show what the tests
/// that passed beside it may have read.
pub(super) fn settle(place: &Place<'_>, decided: Decided, rows: &[CaseResult], again: Again) {
    let Decided {
        passes,
        keys,
        before: old,
        folders,
    } = decided;
    let mut passed = Vec::new();
    for row in rows {
        let Some((key, checked)) = keys.get(&row.id) else {
            continue;
        };
        if passed_within(row, place.ctx.run.budget) {
            passed.push(row.id.clone());
        } else if *checked {
            passes.forget(key);
            let line = format!(
                "{}: its kept pass did not hold when the test ran to check it, so it is dropped \
                 (FG6037)",
                row.id
            );
            place.ctx.launcher.note(&line);
        }
    }
    if again.0 || rows.iter().any(ran_again) {
        let line = "kept no pass of a test program: a test ran a second time in this run";
        place.ctx.launcher.note(line);
        return;
    }
    if let Some(after) = facts::gather(place, &passes_dir(place), &passed) {
        store(place, &passes, &keys, &old, &folders, after);
    }
}

/// Store the pass of each test whose key is the same after the run as before it, and say why the
/// others kept none.
fn store(
    place: &Place<'_>,
    passes: &Passes,
    keys: &BTreeMap<CaseId, (Key, bool)>,
    old: &BTreeMap<CaseId, Facts>,
    folders: &BTreeMap<String, Files>,
    after: facts::Gathered,
) {
    let mut stored = 0;
    let mut unread = BTreeMap::<String, usize>::new();
    for (id, facts) in &after.found {
        let Some((before, _)) = keys.get(id) else {
            continue;
        };
        let now = match facts {
            Ok(facts) => Some(facts.key()),
            Err(why) => {
                *unread.entry(why.clone()).or_default() += 1;
                None
            }
        };
        if storable(true, before, now.as_ref()) && passes.store(before).is_ok() {
            stored += 1;
        }
    }
    let pairs = after
        .found
        .iter()
        .filter_map(|(id, facts)| Some((old.get(id)?, facts.as_ref().ok()?)));
    for line in changed::lines(pairs, folders, &after.folders) {
        place.ctx.launcher.note(&line);
    }
    told_after(place, stored, unread);
}

/// The lines after a run: the tests whose key could not be read again, and how many stored.
fn told_after(place: &Place<'_>, stored: usize, unread: BTreeMap<String, usize>) {
    for (why, count) in unread {
        let line = format!(
            "kept no pass of {count} test(s) whose key could not be read after the run: {why}"
        );
        place.ctx.launcher.note(&line);
    }
    if stored > 0 {
        let plural = if stored == 1 { "" } else { "s" };
        let line = format!("kept the pass of {stored} test program{plural} under its own key");
        place.ctx.launcher.note(&line);
    }
}

fn passes_dir(place: &Place<'_>) -> std::path::PathBuf {
    // The build folder is `<all>/<id>/build`.
    let all = place.built.dir.parent().and_then(Path::parent);
    all.map_or_else(|| place.built.dir.join(PASSES), |all| all.join(PASSES))
}

/// Whether the test passed on its first attempt within its budget, as the judge will find it, so
/// its pass may be kept. The budget is one of the target's settings, which the key holds.
fn passed_within(row: &CaseResult, budget: Option<std::time::Duration>) -> bool {
    let timed = budget.is_none_or(|budget| row.time_or_bound().is_some_and(|took| took <= budget));
    row.reported == Reported::Passed && first_attempt(row) && timed
}

/// Whether the runner says the test ran once: a retry count of none and no earlier attempt.
fn first_attempt(row: &CaseResult) -> bool {
    row.retries == Some(0) && !row.retried()
}

/// Whether the test ran more than once, or the runner cannot say. A skipped test has no count.
fn ran_again(row: &CaseResult) -> bool {
    row.retries.is_some_and(|retries| retries > 0) || row.retried()
}

/// The row of a test that its program's kept pass answers. The pass it keeps passed on its first
/// attempt, within the budget its key holds.
fn kept(id: CaseId, budget: Option<std::time::Duration>) -> CaseResult {
    let mut row = CaseResult::new(id, Reported::Passed, None);
    row.replayed = Replay::Program;
    row.at_most = budget;
    // It was kept from a first attempt.
    row.retries = Some(0);
    row
}

/// The log line that says what the run did with its programs' passes.
fn told(mode: Mode, kept: usize, checked: usize, not: &BTreeMap<String, usize>) -> String {
    let mut line = match mode {
        Mode::Shadow => {
            format!("{checked} test(s) would have kept their pass, and run to check it")
        }
        _ => format!("{kept} test(s) kept their pass: their programs and reads did not change"),
    };
    if mode != Mode::Shadow && checked > 0 {
        line.push_str(&format!("; {checked} ran to check a kept pass"));
    }
    for (why, count) in not {
        line.push_str(&format!("; {count} could keep none: {why}"));
    }
    line
}

#[cfg(test)]
mod tests;
