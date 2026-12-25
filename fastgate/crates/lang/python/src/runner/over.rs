//! Takes files over from a process that still has many of them when the target has a thread for one
//! more: another process has ended, or other work of the run left it. A run that knows no times yet
//! guesses its groups, and one of them may take ten times as long as the rest.
//!
//! The last files that wait in a process go to a new one. Both keep the project's own order, and
//! each loads its files before it runs the first one, as every group does. A plugin takes the one
//! that ends without its last files for a worker of xdist, which also runs only some of the files
//! that it has loaded.

use super::Done;
use crate::process::Ran;
use crate::records::Records;
use std::collections::BTreeSet;

/// So many of the files that did not run are named.
const NAMED: usize = 5;

/// What a process still has to do, in milliseconds: the rest of the file that it runs, and each one
/// that waits behind it.
struct Left {
    now: f64,
    waiting: Vec<f64>,
}

impl Left {
    /// Of a process that has begun a file. A file takes as long as in the last run. Of one without a
    /// past the present file is taken to need as long again, and one that waits to need the `mean`.
    fn of(ran: &Ran, records: &Records, mean: f64) -> Option<Self> {
        let since = ran
            .since
            .filter(|_| !ran.is_over() && ran.claims.is_some())?;
        let present = since.elapsed().as_secs_f64() * 1000.0;
        let usual = |file: &String| records.files.get(file).map(|known| known.ms);
        let now = ran.order.last().and_then(usual);
        let waiting = ran.waiting().iter();
        Some(Self {
            now: now.map_or(present, |usual| match usual > present {
                true => usual - present,
                false => present,
            }),
            waiting: waiting.map(|file| usual(file).unwrap_or(mean)).collect(),
        })
    }

    fn all(&self) -> f64 {
        self.now + self.waiting.iter().sum::<f64>()
    }
}

/// Takes the last files of the process that would end last, when it saves time that another one runs
/// them and there is `room` for that one. Says which process had them. The target ends no sooner
/// when any other process gets help. What a start costs is known from a process that has ended, or
/// from the last run.
pub(super) fn next(
    all: &mut [&mut Ran],
    records: &Records,
    room: &mut dyn FnMut() -> bool,
) -> Option<(usize, Vec<String>)> {
    let ended = all.iter().filter(|ran| ran.is_over());
    let ended = ended.map(|ran| ran.start()).min_by(f64::total_cmp);
    let start = ended.or((!records.files.is_empty()).then_some(records.start))?;
    let done: usize = all.iter().map(|ran| ran.files.len()).sum();
    let took: f64 = all.iter().flat_map(|ran| ran.files.values()).sum();
    let mean = took / done.max(1) as f64;
    let left = |(place, ran): (usize, &&mut Ran)| Some((place, Left::of(ran, records, mean)?));
    let left = all.iter().enumerate().filter_map(left);
    let (place, left) = left.max_by(|(_, a), (_, b)| a.all().total_cmp(&b.all()))?;
    let (count, _) = share(&left, start)?;
    if !room() {
        return None;
    }
    // A process that has just claimed the first of them keeps them. The next look asks anew.
    Some((place, all[place].give(count)?))
}

/// How many of the files that wait in a process another one is to take, and the milliseconds that
/// this saves, when it saves more than the `start` of a process.
fn share(left: &Left, start: f64) -> Option<(usize, f64)> {
    let (mut here, mut there) = (left.all(), start);
    let ends = left.waiting.iter().rev().map(|file| {
        (here, there) = (here - file, there + file);
        here.max(there)
    });
    let (last, end) = ends.enumerate().min_by(|a, b| a.1.total_cmp(&b.1))?;
    let saves = left.all() - end;
    (saves > start).then_some((last + 1, saves))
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
