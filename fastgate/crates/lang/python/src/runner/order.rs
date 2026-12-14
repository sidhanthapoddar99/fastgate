//! A file that fails in a group while plain pytest passes: it misses a file that ran before it, or
//! it and another process want one thing, such as a port. The file runs once more in the project's
//! own order, and what that shows is kept, so the next run needs no second attempt.

use super::{Done, Tally};
use crate::process::{Bench, Job, Outcome, Ran};
use crate::records::Records;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::{CaseResult, Reported};
use std::collections::BTreeMap;

/// More files than this that pass only in one process mean that groups do not suit the suite.
const MOST: usize = 5;

/// Decides every failure of a run in groups, and gives its cases to the tally.
pub(super) fn settle(
    bench: &Bench<'_>,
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
    if !unsure.is_empty() && tally.faults.is_empty() {
        bench.ctx.launcher.note(&format!(
            "{} run once more in one process",
            unsure.join(", ")
        ));
        let job = Job {
            until: unsure.clone(),
            ..Job::default()
        };
        let again = bench.run(&[job], &mut |_| {})?.remove(0);
        breaks_in_order(bench, records, &again, tally);
        let sound = again.outcome() == Outcome::Whole;
        unsure.retain(|file| sound && holds(&again, file, &failed[file]));
        for file in &unsure {
            failed.remove(file);
            second_rows(&again, file, tally);
        }
        remember(bench, records, &again, &unsure, tally)?;
    }
    for (file, rows) in failed {
        records.files.entry(file.clone()).or_default().own = true;
        rows.into_iter().for_each(|row| tally.row(row.clone()));
    }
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

/// Keeps why each file of `cured` failed in its group: with the file before it alone it passes, so
/// the two stay together. A file that fails beside that one too needs the whole suite in one
/// process.
fn remember(
    bench: &Bench<'_>,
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
        let last = again
            .before(file)
            .last()
            .filter(|_| record.needs.is_none() && cured.len() <= MOST);
        let pair = last.map(|last| Job::only(vec![last.clone(), file.clone()]));
        let ran = pair
            .map(|pair| bench.run(&[pair], &mut |_| {}))
            .transpose()?;
        if ran.is_some_and(|ran| ran[0].outcome() == Outcome::Whole && ran[0].passes(file)) {
            record.needs = last.cloned();
            let last = last.map_or("", String::as_str);
            warn(format!(
                "{file} failed in its group and passes after {last}, so the two run together from now on"
            ));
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

#[cfg(test)]
mod tests;
