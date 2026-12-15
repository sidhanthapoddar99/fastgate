//! A test whose program the build linked keeps its pass, without running, while the program's key
//! holds: its bytes, the libraries the system's loader finds for it, its working folder, the files
//! its command names, what the reads table promises it reads in the checkout, its definition and
//! the target's settings. Only a test that the reads table vouches for, by a `[cmake]` entry named
//! like its program or `"*"`, because a program may start other programs and load libraries that
//! no word of its command names. Any other test runs as before.

mod facts;
mod loader;

use super::call::Place;
use crate::folder::PASSES;
use fastgate_reuse::program::{Key, Look, Mode, Passes, storable};
use fastgate_run::{CaseId, CaseResult, Replay, Reported};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// What one run decided for its programs before CTest ran.
pub(super) struct Decided {
    passes: Passes,
    /// The key each looked-at test runs under, and whether it runs to check a kept pass.
    keys: BTreeMap<CaseId, (Key, bool)>,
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
    let Some(facts::Gathered { found, unnamed }) = facts::gather(place, &dir, &ids) else {
        return (None, Vec::new());
    };
    crate::folder::unnamed::keep(&dir, &unnamed);
    let passes = Passes::open(&dir);
    let (mut keys, mut rows) = (BTreeMap::new(), Vec::new());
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
                rows.push(kept(id));
            }
            Look::Check => {
                keys.insert(id, (key, true));
            }
            Look::Run => {
                keys.insert(id, (key, false));
            }
        }
    }
    let checked = keys.values().filter(|(_, check)| *check).count();
    place
        .ctx
        .launcher
        .note(&told(programs.mode, rows.len(), checked, &not));
    (Some(Decided { passes, keys }), rows)
}

/// After CTest ran: stores the pass of each test that passed on its first attempt while its key
/// held, and drops the kept pass of each test that ran to check it and did not pass.
pub(super) fn settle(place: &Place<'_>, decided: Decided, rows: &[CaseResult]) {
    let Decided { passes, keys } = decided;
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
    let Some(after) = facts::gather(place, &passes_dir(place), &passed) else {
        return;
    };
    let mut stored = 0;
    for (id, facts) in after.found {
        let Some((before, _)) = keys.get(&id) else {
            continue;
        };
        let now = facts.ok().map(|facts| facts.key());
        if storable(true, before, now.as_ref()) && passes.store(before).is_ok() {
            stored += 1;
        }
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
    let timed = budget.is_none_or(|budget| row.duration.is_some_and(|took| took <= budget));
    row.reported == Reported::Passed && !row.retried() && timed
}

/// The row of a test that its program's kept pass answers. The pass it keeps passed on its first
/// attempt, within the budget its key holds.
fn kept(id: CaseId) -> CaseResult {
    let mut row = CaseResult::new(id, Reported::Passed, None);
    row.replayed = Replay::Program;
    row.within_budget = true;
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
