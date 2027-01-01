//! A file that fails in a group while plain pytest passes: it misses a file that ran before it, or
//! it and another process want one thing, such as a port. The file runs once more, first with the
//! files it last passed with and then in the project's own order, which may have run already beside
//! the last groups. What that shows is kept, so the next run needs no second attempt.

use super::early::Found;
use super::search::{cures, needed};
use super::stop::Proof;
use super::{Done, Tally};
use crate::process::{Bench, Job, Outcome, Ran};
use crate::records::Records;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::{CaseResult, Reported};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

/// More files than this that pass only in one process mean that groups do not suit the suite.
const MOST: usize = 5;

/// A file that failed in its group and passed in this process, in the project's own order.
type Cured = (String, Rc<Ran>);

/// The failed cases of each file.
type Failed<'a> = BTreeMap<&'a String, Vec<&'a CaseResult>>;

/// Decides every failure of a run in groups, and gives its cases to the tally.
pub(super) fn settle(
    (bench, width): (&Bench<'_>, u32),
    records: &mut Records,
    done: &[Done],
    found: Found,
    tally: &mut Tally<'_>,
) -> fastgate_diag::Result<()> {
    let mut failed = Failed::new();
    let mut unsure = Vec::new();
    let proof = Proof {
        records,
        root: bench.ctx.root,
        split: true,
        beside: Some(&found.beside),
    };
    for (job, ran) in done {
        for (file, row) in &ran.failed {
            let rows = failed.entry(file).or_default();
            if rows.is_empty() && !proof.holds(job, ran, file) {
                unsure.push(file.clone());
            }
            rows.push(row);
        }
    }
    // A run that is broken already gives no pass, so a second look could change nothing.
    if tally.faults.is_empty() {
        fails_as_before(bench, records, done, &mut unsure)?;
    }
    let mut cured = in_order(bench, records, found.ran, unsure, &mut failed, tally)?;
    // A failure that is explained no longer says why a process left cases behind.
    if !cured.is_empty() && done.iter().any(|(_, ran)| ran.cut_short()) {
        tally.fault(
            bench.ctx.target,
            "a pytest process stopped early, and its other cases did not run",
        );
    }
    beside_the_check(bench, done, &found.beside, &mut cured, tally)?;
    remember((bench, width), records, &cured, tally)?;
    for (file, rows) in failed {
        records.files.entry(file.clone()).or_default().own = true;
        rows.into_iter().for_each(|row| tally.row(row.clone()));
    }
    Ok(())
}

/// Judges the files of `unsure` by the project's own order, and takes those that pass in it out of
/// `failed`. `early` is the check that ran beside the last groups, when it can be trusted.
fn in_order(
    bench: &Bench<'_>,
    records: &mut Records,
    mut early: Option<Ran>,
    mut unsure: Vec<String>,
    failed: &mut Failed<'_>,
    tally: &mut Tally<'_>,
) -> fastgate_diag::Result<Vec<Cured>> {
    let mut cured = Vec::new();
    while !unsure.is_empty() && tally.faults.is_empty() {
        // The early check says nothing of a file it did not reach, so that one needs another.
        let reached = |file: &str| match &early {
            Some(ran) => ran.files.contains_key(file),
            None => true,
        };
        let asked: Vec<_> = unsure.extract_if(.., |file| reached(file)).collect();
        let how = if early.is_some() {
            ", which began beside the last groups"
        } else {
            ""
        };
        let files = asked.join(", ");
        let launcher = bench.ctx.launcher;
        launcher.note(&format!("{files} run once more in one process{how}"));
        let again = match early.take() {
            Some(ran) => ran,
            None => {
                let until = asked.clone();
                let job = Job {
                    until,
                    ..Job::default()
                };
                bench.run(&[job], true, &mut |_| {})?.remove(0)
            }
        };
        breaks_in_order(bench, records, &again, tally);
        let sound = again.outcome() == Outcome::Whole;
        let again = Rc::new(again);
        for file in asked {
            if sound && holds(&again, &file, &failed[&file]) {
                failed.remove(&file);
                second_rows(&again, &file, tally);
                cured.push((file, Rc::clone(&again)));
            }
        }
    }
    Ok(cured)
}

/// Takes the files out of `unsure` that fail again with the files they last passed with: the failure
/// is their own, and the whole suite in one process could only say it later. The last run's groups
/// run side by side, each up to its last file in doubt.
fn fails_as_before(
    bench: &Bench<'_>,
    records: &Records,
    done: &[Done],
    unsure: &mut Vec<String>,
) -> fastgate_diag::Result<()> {
    let here: BTreeSet<_> = done.iter().flat_map(|(_, ran)| &ran.order).collect();
    let passed = |file: &String| records.files.get(file).is_some_and(|record| record.passed);
    let asked = |file: &String| unsure.contains(file) && passed(file);
    let up_to_last = |group: &Vec<String>| {
        let last = group.iter().rposition(asked)?;
        let files = group[..=last].iter().filter(|file| here.contains(file));
        Some(Job::only(files.cloned().collect()))
    };
    let jobs: Vec<_> = records.groups.iter().filter_map(up_to_last).collect();
    if jobs.is_empty() {
        return Ok(());
    }
    bench.ctx.launcher.note(&format!(
        "{} run once more with the files they last passed with",
        unsure.join(", ")
    ));
    let again = bench.run(&jobs, true, &mut |_| {})?;
    unsure.retain(|file| {
        let mut ran = again.iter().filter(|ran| ran.files.contains_key(file));
        ran.all(|ran| ran.passes(file))
    });
    Ok(())
}

/// Whether the second attempt proves the file: all of it ran and passed, with every case that had
/// failed. A file that could not be loaded the first time had no cases to name.
fn holds(again: &Ran, file: &str, failed: &[&CaseResult]) -> bool {
    let ran =
        |row: &&CaseResult| row.id.0 == file || again.good.iter().any(|good| good.id == row.id);
    again.passes(file) && failed.iter().all(ran)
}

/// A case that passed in its group and fails in the project's own order fails under plain pytest
/// too. So this run is no pass, and the next one uses that order.
fn breaks_in_order(bench: &Bench<'_>, records: &mut Records, again: &Ran, tally: &mut Tally<'_>) {
    let passed = |row: &&CaseResult| {
        let mut rows = tally.rows.iter();
        rows.any(|known| known.id == row.id && known.reported == Reported::Passed)
    };
    if let Some(row) = again.failed.iter().map(|(_, row)| row).find(passed) {
        let why = format!(
            "`{}` fails in the project's own order, and passed beside other processes",
            row.id
        );
        tally.fault(bench.ctx.target, &why);
        records.clash = Some(why);
    }
}

/// The second attempt's rows for the cases of `file` that have none yet. Each says it was no first
/// attempt, so no pass is kept from this run.
fn second_rows(again: &Ran, file: &str, tally: &mut Tally<'_>) {
    for row in &again.good {
        let of = row
            .id
            .0
            .strip_prefix(file)
            .is_some_and(|rest| rest.starts_with(' '));
        if of && tally.rows.iter().all(|known| known.id != row.id) {
            let mut row = row.clone();
            row.retries = Some(1);
            tally.row(row);
        }
    }
}

fn warn(bench: &Bench<'_>, tally: &mut Tally<'_>, text: &str) {
    let text = format!("target `{}`: {text}", bench.ctx.target);
    let warning = Diagnostic::warning(&code::FLAKY_CASE, text);
    tally.warnings.push(warning.of_check(bench.ctx.target));
}

/// Takes the files out of `cured` that failed only because the early check ran beside their group:
/// the same groups pass without it. No other file cures them, so there is nothing to keep.
fn beside_the_check(
    bench: &Bench<'_>,
    done: &[Done],
    beside: &BTreeSet<String>,
    cured: &mut Vec<Cured>,
    tally: &mut Tally<'_>,
) -> fastgate_diag::Result<()> {
    let asked = |file: &String| beside.contains(file) && cured.iter().any(|(one, _)| one == file);
    let up_to_last = |(_, ran): &Done| {
        let last = ran.order.iter().rposition(asked)?;
        Some(Job::only(ran.order[..=last].to_vec()))
    };
    let jobs: Vec<_> = done.iter().filter_map(up_to_last).collect();
    if jobs.is_empty() {
        return Ok(());
    }
    let again = bench.run(&jobs, true, &mut |_| {})?;
    let passes = |file: &String| again.iter().any(|ran| cures(ran, file));
    for (file, _) in cured.extract_if(.., |(file, _)| beside.contains(file) && passes(file)) {
        let text = format!(
            "{file} failed beside a process that ran the same file, and passes without it. Both may \
             want one thing, such as a port"
        );
        warn(bench, tally, &text);
    }
    Ok(())
}

/// Keeps why each file of `cured` failed in its group: it passes after one earlier file, so the two
/// stay together. A file that no single one cures needs the whole suite in one process.
fn remember(
    (bench, width): (&Bench<'_>, u32),
    records: &mut Records,
    cured: &[Cured],
    tally: &mut Tally<'_>,
) -> fastgate_diag::Result<()> {
    for (file, again) in cured {
        let record = records.files.entry(file.clone()).or_default();
        let need = match record.needs.is_none() && cured.len() <= MOST {
            true => needed(bench, width, again, file)?,
            false => None,
        };
        if let Some(need) = need {
            let text = format!(
                "{file} failed in its group and passes after {need}, so the two run together from now on"
            );
            warn(bench, tally, &text);
            record.needs = Some(need);
        } else {
            let text = format!(
                "{file} passes only in one process with the other test files, so the target runs \
                 in one from now on. Write `split: false` in its group of tests to say so"
            );
            warn(bench, tally, &text);
            records.clash = Some(format!("{file} passes only in one process"));
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
