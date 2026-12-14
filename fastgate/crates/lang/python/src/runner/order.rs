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
            true => needed(bench, width, again.before(file), file)?,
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

/// The one file of `before` that `file` passes after. The last one is the likeliest, and alone
/// with it nothing else takes what the file wants. Then all of them run in parts side by side, and
/// the part that cures the file is cut again.
fn needed(
    bench: &Bench<'_>,
    width: u32,
    before: &[String],
    file: &String,
) -> fastgate_diag::Result<Option<String>> {
    let mut parts: Vec<_> = before
        .last()
        .map(std::slice::from_ref)
        .into_iter()
        .collect();
    let mut left = before;
    while !parts.is_empty() {
        let jobs: Vec<_> = parts
            .iter()
            .map(|part| Job::only(part.iter().chain([file]).cloned().collect()))
            .collect();
        let ran = bench.run(&jobs, true, &mut |_| {})?;
        let cures = |ran: &Ran| ran.outcome() == Outcome::Whole && ran.passes(file);
        let cure = parts.iter().zip(&ran).find(|(_, ran)| cures(ran));
        left = match cure {
            Some(([one], _)) => return Ok(Some(one.clone())),
            Some((part, _)) => part,
            // Only the last file was asked yet.
            None if left.len() == before.len() && parts.len() == 1 => &before[..before.len() - 1],
            None => break,
        };
        parts = left
            .rchunks(left.len().div_ceil(width as usize).max(1))
            .collect();
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
