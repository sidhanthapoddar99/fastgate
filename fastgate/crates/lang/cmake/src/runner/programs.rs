//! A test whose program the build linked keeps its pass on the run graph, without running, while
//! the program's key holds: its bytes, the libraries the system's loader finds for it, its working
//! folder, the files its command names, the group-counted files the build did not read (narrowed by
//! `data-readers` when present), its definition and the target's settings. Any other test runs as
//! before.

mod artifacts;
mod bytes;
mod changed;
mod facts;
mod loader;
mod looked;
mod named;
mod places;
mod sources;

use super::call::Place;
use super::leftovers::Before;
use super::reds::reusable;
use fastgate_reuse::program::{Facts, Files, Key, Look, storable};
use fastgate_run::contract::ProgramWork;
use fastgate_run::{CaseId, CaseResult, Replay, Reported};
use looked::Looked;
use sources::Sources;
use std::collections::{BTreeMap, BTreeSet};

/// What one run decided for its programs before CTest ran.
pub(super) struct Decided {
    /// The graph work of each test that runs, and whether it runs to check a kept pass.
    works: BTreeMap<CaseId, (ProgramWork, bool)>,
    /// The facts of each looked-at test before CTest ran, and the files of their working folders.
    before: BTreeMap<CaseId, Facts>,
    folders: BTreeMap<String, Files>,
    sources: Sources,
    /// Parsed custom commands, build-folder ELF artifacts, and unloaded shared libs (once per run).
    ctx: facts::Context,
}

/// Takes each test whose kept pass answers out of `chosen`, and gives its passing row.
pub(super) fn decide(
    place: &Place<'_>,
    chosen: &mut BTreeSet<&CaseId>,
    clashes: Option<&crate::clashes::Clashes<'_>>,
) -> (Option<Decided>, Vec<CaseResult>) {
    let Some(programs) = place.ctx.programs else {
        return (None, Vec::new());
    };
    if chosen.is_empty() || programs.counted.is_none() || place.built.compiled.refusal.is_some() {
        return (None, Vec::new());
    }
    let ids: Vec<CaseId> = chosen.iter().map(|id| (*id).clone()).collect();
    let sources = Sources::of(place, &ids);
    let mut ctx = facts::Context::of(place);
    let Some(facts::Gathered { found, folders }) =
        facts::gather(place, &ids, &sources.files, &mut ctx)
    else {
        return (None, Vec::new());
    };
    let mut ready: Vec<(CaseId, Facts, Key)> = Vec::new();
    let mut not = BTreeMap::<String, usize>::new();
    let mut looked = Looked::new(&folders);
    for (id, facts) in found {
        match facts {
            Ok(facts) => {
                looked.add(place, &id, &facts);
                let key = facts.key();
                ready.push((id, facts, key));
            }
            Err(why) => *not.entry(why).or_default() += 1,
        }
    }
    let entries: Vec<(&str, &Key)> = ready
        .iter()
        .map(|(id, _, key)| (id.0.as_str(), key))
        .collect();
    let mut restricted = place.tests.restricted();
    // An earlier clash can put one CTest on a slot of its own.
    let mut width = place.width;
    if let Some(clashes) = clashes {
        let mut apart = chosen
            .iter()
            .copied()
            .filter(|id| clashes.has(id))
            .peekable();
        if apart.peek().is_some() {
            width = width.saturating_sub(1);
            // A test bound to any other test has no program pass.
            restricted.extend(apart);
        }
    }
    let mut looked_up = programs.look_many(&entries, place.ctx.case_order, width, |i| {
        !restricted.contains(&ready[i].0)
    });
    let mut lines = Vec::new();
    if looked_up.iter().any(|(look, _)| *look == Look::Kept)
        && let Err(why) = programs.confirm_kept()
    {
        for (look, _) in &mut looked_up {
            if *look == Look::Kept {
                *look = Look::Run;
            }
        }
        lines.push(format!("no test kept its pass: {why}"));
    }
    let (works, rows, before, starts) = partition(chosen, ready, looked_up);
    programs.starts(&starts);
    let checked = works.values().filter(|(_, check)| *check).count();
    let run = works
        .iter()
        .filter(|(_, (_, check))| !check)
        .map(|(id, _)| id);
    if lines.is_empty() {
        lines.push(told(rows.len(), checked, &not));
    }
    lines.extend(looked.lines(place, run));
    say(place, lines);
    let decided = Decided {
        works,
        before,
        folders,
        sources: sources.watched(),
        ctx,
    };
    (Some(decided), rows)
}

#[expect(clippy::type_complexity)]
fn partition(
    chosen: &mut BTreeSet<&CaseId>,
    ready: Vec<(CaseId, Facts, Key)>,
    looked_up: Vec<(Look, Option<ProgramWork>)>,
) -> (
    BTreeMap<CaseId, (ProgramWork, bool)>,
    Vec<CaseResult>,
    BTreeMap<CaseId, Facts>,
    Vec<ProgramWork>,
) {
    let (mut works, mut rows, mut before, mut starts) =
        (BTreeMap::new(), Vec::new(), BTreeMap::new(), Vec::new());
    for ((id, facts, _), (look, work)) in ready.into_iter().zip(looked_up) {
        match look {
            Look::Kept => {
                chosen.remove(&id);
                rows.push(kept(id));
            }
            look => {
                if let Some(work) = work {
                    starts.push(work.clone());
                    works.insert(id.clone(), (work, look == Look::Check));
                    before.insert(id, facts);
                }
            }
        }
    }
    (works, rows, before, starts)
}

/// After CTest ran: records any new regular files left in build working folders, stages green
/// graph rows for tests that passed on their first attempt while their key held, and invalidates
/// any kept pass that failed when run to check it.
///
/// Only the tests that ran twice (`ran_again`) keep no pass from this run: what the first call
/// left in a working folder inside the build never counts as a working-folder input (whether
/// cleared before a second attempt or kept on disk after the run), so other tests that passed on
/// their first attempt still have a sound working-folder key.
pub(super) fn settle(place: &Place<'_>, decided: Decided, rows: &[CaseResult], before: &Before) {
    let Decided {
        works,
        before: old,
        folders,
        mut sources,
        mut ctx,
    } = decided;
    ctx.finish_leftovers(before);
    let opened = sources.opened(&place.built.dir);
    let mut passed = Vec::new();
    for row in rows {
        let Some((_, checked)) = works.get(&row.id) else {
            continue;
        };
        if reusable(row, place.ctx.run.budget) {
            if !ran_again(row) {
                passed.push(row.id.clone());
            }
            continue;
        }
        if *checked {
            // The test may have been skipped, which ends no other pass on its own.
            place.reds.end(&row.id);
            let line = format!(
                "{}: its kept pass did not hold when the test ran to check it, so it is dropped \
                 (FG6037)",
                row.id
            );
            say(place, vec![line]);
        }
    }
    if let Some(first) = opened.first() {
        let line = format!(
            "kept no pass of a test program: a test opened `{}`, which the build made and \
             compiled. From the next run on its content counts for every test in its folder",
            first.trim_end()
        );
        say(place, vec![line]);
        return;
    }
    if passed.is_empty() {
        return;
    }
    if let Some(after) = facts::gather(place, &passed, &sources.files, &mut ctx) {
        store(place, &works, &old, &folders, after);
    }
}

/// Logs `lines` and records them for `fastgate why`.
fn say(place: &Place<'_>, lines: Vec<String>) {
    for line in &lines {
        place.ctx.launcher.note(line);
    }
    if let Some(programs) = place.ctx.programs {
        programs.tell(lines);
    }
}

/// Stages green graph rows for tests whose key is the same after the run as before it, and says
/// why the others keep none.
fn store(
    place: &Place<'_>,
    works: &BTreeMap<CaseId, (ProgramWork, bool)>,
    old: &BTreeMap<CaseId, Facts>,
    folders: &BTreeMap<String, Files>,
    after: facts::Gathered,
) {
    let Some(programs) = place.ctx.programs else {
        return;
    };
    let mut held = Vec::new();
    let mut unread = BTreeMap::<String, usize>::new();
    for (id, facts) in &after.found {
        let (Some((work, _)), Some(before)) = (works.get(id), old.get(id)) else {
            continue;
        };
        match facts {
            Ok(now) if storable(true, true, before, now) => {
                if let Some(row) = programs.make_row(work.clone(), now) {
                    held.push(row);
                }
            }
            Ok(_) => {}
            Err(why) => *unread.entry(why.clone()).or_default() += 1,
        }
    }
    let pairs = after
        .found
        .iter()
        .filter_map(|(id, facts)| Some((old.get(id)?, facts.as_ref().ok()?)));
    let mut lines = changed::lines(changed::MEANWHILE, pairs, folders, &after.folders);
    lines.extend(told_after(held.len(), unread));
    say(place, lines);
    programs.leave(held);
}

/// The lines after a run: the tests whose key could not be read again, and how many keep a pass.
fn told_after(held: usize, unread: BTreeMap<String, usize>) -> Vec<String> {
    let mut lines = Vec::new();
    for (why, count) in unread {
        lines.push(format!(
            "kept no pass of {count} test(s) whose key could not be read after the run: {why}"
        ));
    }
    if held > 0 {
        let plural = if held == 1 { "" } else { "s" };
        lines.push(format!(
            "the pass of {held} test program{plural} is kept under its own key, unless the run \
             says otherwise"
        ));
    }
    lines
}

/// Whether the test ran more than once, or the runner cannot say. A skipped test has no count.
fn ran_again(row: &CaseResult) -> bool {
    row.retries.is_some_and(|retries| retries > 0) || row.retried()
}

/// The row of a test that its program's kept pass answers. The pass it keeps passed on its first
/// attempt. The stored pass carries no measurement.
fn kept(id: CaseId) -> CaseResult {
    let mut row = CaseResult::new(id, Reported::Passed, None);
    row.replayed = Replay::Program;
    // It was kept from a first attempt.
    row.retries = Some(0);
    row
}

/// The log line that says what the run did with its programs' passes.
fn told(kept: usize, checked: usize, not: &BTreeMap<String, usize>) -> String {
    let mut line = if kept == 0 {
        "no test kept its pass".to_owned()
    } else {
        format!("{kept} test(s) kept their pass: their programs and reads did not change")
    };
    if checked > 0 {
        line.push_str(&format!("; {checked} ran to check a kept pass"));
    }
    for (why, count) in not {
        line.push_str(&format!("; {count} could keep none: {why}"));
    }
    line
}

#[cfg(test)]
mod tests;
