//! A test whose program the build linked keeps its pass, without running, while the program's key
//! holds: its bytes, the libraries the system's loader finds for it, its working folder, the files
//! its command names, what the reads table promises it reads in the checkout, its definition and
//! the target's settings. Only a test that the reads table vouches for, by a `[cmake]` entry named
//! like its program or `"*"`, because a program may start other programs and load libraries that
//! no word of its command names. Any other test runs as before.

mod changed;
mod facts;
mod loader;
mod looked;
mod named;
mod places;
mod sources;

use super::apart::Again;
use super::call::Place;
use super::reds::{dir, passed_within, test};
use fastgate_reuse::program::{Facts, Files, Look, Mode, Passes, Under, storable};
use fastgate_run::{CaseId, CaseResult, Replay, Reported};
use looked::Looked;
use sources::Sources;
use std::collections::{BTreeMap, BTreeSet};

/// What one run decided for its programs before CTest ran.
pub(super) struct Decided {
    passes: Passes,
    /// Where the pass of each looked-at test lies, and whether it runs to check a kept one.
    keys: BTreeMap<CaseId, (Under, bool)>,
    /// The facts of each looked-at test before CTest ran, and the files of their working folders.
    before: BTreeMap<CaseId, Facts>,
    folders: BTreeMap<String, Files>,
    sources: Sources,
}

/// Takes each test whose kept pass answers out of `chosen`, and gives its passing row.
pub(super) fn decide(
    place: &Place<'_>,
    chosen: &mut BTreeSet<&CaseId>,
) -> (Option<Decided>, Vec<CaseResult>) {
    let Some(programs) = place.ctx.programs else {
        return (None, Vec::new());
    };
    let dir = dir(place.built);
    let ids: Vec<CaseId> = chosen.iter().map(|id| (*id).clone()).collect();
    let sources = Sources::of(place, &ids);
    let Some(facts::Gathered {
        found,
        unnamed,
        folders,
    }) = facts::gather(place, &dir, &ids, &sources.files)
    else {
        return (None, Vec::new());
    };
    crate::folder::unnamed::keep(&dir, &unnamed);
    let passes = Passes::open(&dir);
    let (mut keys, mut rows, mut before) = (BTreeMap::new(), Vec::new(), BTreeMap::new());
    let mut not = BTreeMap::<String, usize>::new();
    let mut looked = Looked::new(&folders);
    for (id, facts) in found {
        let facts = match facts {
            Ok(facts) => facts,
            Err(why) => {
                *not.entry(why).or_default() += 1;
                continue;
            }
        };
        looked.add(place, &id, &facts);
        let test = test(place.ctx.target, &id);
        let (look, under) = passes.look(facts.key(), &test, programs.mode, &mut || programs.draw());
        match look {
            Look::Kept => {
                chosen.remove(&id);
                rows.push(kept(id, place.ctx.run.budget));
            }
            look => {
                keys.insert(id.clone(), (under, look == Look::Check));
                before.insert(id, facts);
            }
        }
    }
    let checked = keys.values().filter(|(_, check)| *check).count();
    let run = keys.iter().filter(|(_, (_, check))| !check);
    let mut lines = vec![told(programs.mode, rows.len(), checked, &not)];
    lines.extend(looked.lines(place, run.map(|(id, _)| id)));
    for line in lines {
        say(place, line);
    }
    let decided = Decided {
        passes,
        keys,
        before,
        folders,
        sources: sources.watched(),
    };
    (Some(decided), rows)
}

/// After CTest ran: leaves with the run the pass of each test that passed on its first attempt while
/// its key held, and drops the kept pass of each test that ran to check it and did not pass. A run in which
/// any test ran a second time stores nothing: before that attempt the files the first call left in
/// the working folders are removed, so the folders after the run no longer show what the tests
/// that passed beside it may have read.
pub(super) fn settle(place: &Place<'_>, decided: Decided, rows: &[CaseResult], again: Again) {
    let Decided {
        passes,
        keys,
        before: old,
        folders,
        mut sources,
    } = decided;
    let opened = sources.opened(&place.built.dir);
    let mut passed = Vec::new();
    for row in rows {
        let Some((under, checked)) = keys.get(&row.id) else {
            continue;
        };
        if passed_within(row, place.ctx.run.budget) {
            passed.push(row.id.clone());
            continue;
        }
        passes.forget(under);
        if *checked {
            // The test may have been skipped, which ends no other pass.
            place.reds.end(&row.id);
            let line = format!(
                "{}: its kept pass did not hold when the test ran to check it, so it is dropped \
                 (FG6037)",
                row.id
            );
            say(place, line);
        }
    }
    if again.0 || rows.iter().any(ran_again) {
        let line = "kept no pass of a test program: a test ran a second time in this run";
        say(place, line.to_owned());
        return;
    }
    if let Some(first) = opened.first() {
        let line = format!(
            "kept no pass of a test program: a test opened `{}`, which the build made and \
             compiled. From the next run on its content counts for every test in its folder",
            first.trim_end()
        );
        say(place, line);
        return;
    }
    if let Some(after) = facts::gather(place, &dir(place.built), &passed, &sources.files) {
        store(place, passes, &keys, &old, &folders, after);
    }
}

/// Says `line` in the log, and for `fastgate why`.
fn say(place: &Place<'_>, line: String) {
    place.ctx.launcher.note(&line);
    if let Some(programs) = place.ctx.programs {
        programs.tell(line);
    }
}

/// Leaves the pass of each test whose key is the same after the run as before it, and says why the
/// others keep none.
fn store(
    place: &Place<'_>,
    passes: Passes,
    keys: &BTreeMap<CaseId, (Under, bool)>,
    old: &BTreeMap<CaseId, Facts>,
    folders: &BTreeMap<String, Files>,
    after: facts::Gathered,
) {
    let mut held = Vec::new();
    let mut unread = BTreeMap::<String, usize>::new();
    for (id, facts) in &after.found {
        let Some((under, _)) = keys.get(id) else {
            continue;
        };
        let now = match facts {
            Ok(facts) => Some(facts.key()),
            Err(why) => {
                *unread.entry(why.clone()).or_default() += 1;
                None
            }
        };
        if storable(true, &under.key, now.as_ref()) {
            held.push(under.clone());
        }
    }
    let pairs = after
        .found
        .iter()
        .filter_map(|(id, facts)| Some((old.get(id)?, facts.as_ref().ok()?)));
    for line in changed::lines(changed::MEANWHILE, pairs, folders, &after.folders) {
        say(place, line);
    }
    told_after(place, held.len(), unread);
    if let Some(programs) = place.ctx.programs {
        programs.leave(passes, held);
    }
}

/// The lines after a run: the tests whose key could not be read again, and how many keep a pass.
fn told_after(place: &Place<'_>, held: usize, unread: BTreeMap<String, usize>) {
    for (why, count) in unread {
        let line = format!(
            "kept no pass of {count} test(s) whose key could not be read after the run: {why}"
        );
        say(place, line);
    }
    if held > 0 {
        let plural = if held == 1 { "" } else { "s" };
        let line = format!(
            "the pass of {held} test program{plural} is kept under its own key, unless the run \
             says otherwise (FG2065)"
        );
        say(place, line);
    }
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
        _ if kept == 0 => "no test kept its pass".to_owned(),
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
