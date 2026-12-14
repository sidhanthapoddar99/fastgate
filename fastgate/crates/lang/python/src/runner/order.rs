//! A file that fails in a group while plain pytest passes: it misses a file that ran before it, or
//! it and another process want one thing, such as a port. The file runs once more, first with the
//! files it last passed with and then in the project's own order. What that shows is kept, so the
//! next run needs no second attempt.

use super::{Done, Tally};
use crate::groups::parts;
use crate::process::{Bench, Job, Outcome, Ran};
use crate::records::{FileRecord, Records};
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::{CaseResult, Reported};
use std::collections::{BTreeMap, BTreeSet};

/// More files than this that pass only in one process mean that groups do not suit the suite.
const MOST: usize = 5;

/// Decides every failure of a run in groups, and gives its cases to the tally.
pub(super) fn settle(
    (bench, width): (&Bench<'_>, u32),
    records: &mut Records,
    done: &[Done],
    tally: &mut Tally<'_>,
) -> fastgate_diag::Result<()> {
    let mut failed: BTreeMap<&String, Vec<&CaseResult>> = BTreeMap::new();
    let mut unsure = Vec::new();
    for (_, ran) in done {
        for (file, row) in &ran.failed {
            let rows = failed.entry(file).or_default();
            if rows.is_empty() && !records.owns_failure(file, ran.before(file)) {
                unsure.push(file.clone());
            }
            rows.push(row);
        }
    }
    // A run that is broken already gives no pass, so a second look could change nothing.
    if tally.faults.is_empty() {
        fails_as_before(bench, records, done, &mut unsure)?;
    }
    if !unsure.is_empty() && tally.faults.is_empty() {
        bench.ctx.launcher.note(&format!(
            "{} run once more in one process",
            unsure.join(", ")
        ));
        let job = Job {
            until: unsure.clone(),
            ..Job::default()
        };
        let again = bench.run(&[job], true, &mut |_| {})?.remove(0);
        breaks_in_order(bench, records, &again, tally);
        let sound = again.outcome() == Outcome::Whole;
        unsure.retain(|file| sound && holds(&again, file, &failed[file]));
        for file in &unsure {
            failed.remove(file);
            second_rows(&again, file, tally);
        }
        remember((bench, width), records, &again, &unsure, tally)?;
    }
    for (file, rows) in failed {
        records.files.entry(file.clone()).or_default().own = true;
        rows.into_iter().for_each(|row| tally.row(row.clone()));
    }
    Ok(())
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

/// Keeps why each file of `cured` failed in its group: it passes after one earlier file, so the two
/// stay together. A file that no single one cures needs the whole suite in one process.
fn remember(
    (bench, width): (&Bench<'_>, u32),
    records: &mut Records,
    again: &Ran,
    cured: &[String],
    tally: &mut Tally<'_>,
) -> fastgate_diag::Result<()> {
    let mut warn = |text: String| {
        let text = format!("target `{}`: {text}", bench.ctx.target);
        tally
            .warnings
            .push(Diagnostic::warning(&code::FLAKY_CASE, text));
    };
    for file in cured {
        let record = records.files.entry(file.clone()).or_default();
        let need = match record.needs.is_none() && cured.len() <= MOST {
            true => needed(bench, width, again, file)?,
            false => None,
        };
        if let Some(need) = need {
            warn(format!(
                "{file} failed in its group and passes after {need}, so the two run together from now on"
            ));
            record.needs = Some(need);
        } else {
            warn(format!(
                "{file} passes only in one process with the other test files, so the target runs in \
                 one from now on. Set `split = false` to say so in the config"
            ));
            records.clash = Some(format!("{file} passes only in one process"));
            break;
        }
    }
    Ok(())
}

/// The one file that `file` passes after, of those `again` ran before it. The last one is the
/// likeliest, and alone with it nothing else takes what the file wants. Then all of them run in even
/// parts side by side, and the part that cures the file is cut again.
fn needed(
    bench: &Bench<'_>,
    width: u32,
    again: &Ran,
    file: &String,
) -> fastgate_diag::Result<Option<String>> {
    let before = again.before(file);
    let mut cut: Vec<_> = before
        .last()
        .map(|last| vec![last.clone()])
        .into_iter()
        .collect();
    let cost = |name: &String| {
        let ms = again.files.get(name).copied().unwrap_or_default();
        (
            name.clone(),
            FileRecord {
                ms,
                ..FileRecord::default()
            },
        )
    };
    let mut left: BTreeMap<_, _> = before.iter().rev().skip(1).map(cost).collect();
    while !cut.is_empty() {
        let with = |part: &Vec<String>| Job::only(part.iter().chain([file]).cloned().collect());
        let jobs: Vec<_> = cut.iter().map(with).collect();
        let ran = bench.run(&jobs, true, &mut |_| {})?;
        let cures = |ran: &Ran| ran.outcome() == Outcome::Whole && ran.passes(file);
        match cut.iter().zip(&ran).find(|(_, ran)| cures(ran)) {
            Some((part, _)) if part.len() == 1 => return Ok(part.first().cloned()),
            Some((part, _)) => left.retain(|name, _| part.contains(name)),
            // Only the last file was asked yet.
            None if cut.len() == 1 && cut[0].first() == before.last() => {}
            None => break,
        }
        cut = parts(&left, width);
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
