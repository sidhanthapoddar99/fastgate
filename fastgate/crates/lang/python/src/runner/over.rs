//! Takes files over from a process that still has many of them when another has ended. A run that
//! knows no times yet guesses its groups, and one of them may take ten times as long as the rest.
//!
//! The last files that wait in a process go to a new one. Both keep the project's own order, and
//! each loads its files before it runs the first one, as every group does. A plugin takes the one
//! that ends without its last files for a worker of xdist, which also runs only some of the files
//! that it has loaded.

use super::Done;
use crate::process::Ran;
use std::collections::BTreeSet;

/// So many of the files that did not run are named.
const NAMED: usize = 5;

/// Takes the last files of the process that saves the most when another runs them, and says which
/// process had them. Asked when one has ended, so what a start costs is known.
pub(super) fn next(all: &mut [&mut Ran]) -> Option<(usize, Vec<String>)> {
    let ended = all.iter().filter(|ran| ran.is_over());
    let start = ended.map(|ran| ran.start()).min_by(f64::total_cmp)?;
    let done: usize = all.iter().map(|ran| ran.files.len()).sum();
    let mean = all.iter().flat_map(|ran| ran.files.values()).sum::<f64>() / done as f64;
    let gain = |(place, ran): (usize, &&mut Ran)| {
        let present = ran.since.filter(|_| !ran.is_over())?.elapsed();
        let (count, saves) = share(ran.waiting(), present.as_secs_f64() * 1000.0, mean, start)?;
        Some((saves, place, count))
    };
    let gains = all.iter().enumerate().filter_map(gain);
    let (_, place, count) = gains.max_by(|a, b| a.0.total_cmp(&b.0))?;
    // A process that has just claimed the first of them keeps them. The next look asks anew.
    Some((place, all[place].give(count)?))
}

/// How many of the files that wait in a process another one is to take, and the milliseconds that
/// this saves, when it saves more than the `start` of a process. The file that runs has taken
/// `present` and is taken to need as long again, and each other one to need the `mean`.
fn share(waiting: usize, present: f64, mean: f64, start: f64) -> Option<(usize, f64)> {
    let all = waiting as f64;
    let even = all / 2.0 + (present - start) / (2.0 * mean);
    let count = even.round().max(1.0).min(all);
    let after = (present + (all - count) * mean).max(start + count * mean);
    let saves = present + all * mean - after;
    (waiting > 0 && saves > start).then_some((count as usize, saves))
}

/// Names the files that a process was to run and that none has begun or ended.
pub(super) fn lost(done: &[Done]) -> Option<String> {
    let ran = || done.iter().map(|(_, ran)| ran);
    let here: BTreeSet<_> = ran()
        .flat_map(|ran| ran.files.keys().chain(&ran.order))
        .collect();
    let mut lost: BTreeSet<_> = ran().flat_map(|ran| &ran.planned).collect();
    lost.retain(|file| !here.contains(file));
    let named: Vec<_> = lost.iter().take(NAMED).map(|file| file.as_str()).collect();
    let more = match lost.len().saturating_sub(NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let named = named.join(", ");
    (!lost.is_empty()).then(|| format!("these test files did not run: {named}{more}"))
}

#[cfg(test)]
mod tests;
