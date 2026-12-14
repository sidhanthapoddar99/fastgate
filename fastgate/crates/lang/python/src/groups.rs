//! Which test files run side by side in one pytest process each. Pure, so every rule is tested
//! without a process.

use crate::records::FileRecord;
use std::collections::{BTreeMap, BTreeSet};

/// A split that is at most this much slower than the best one is as good as it, so no process
/// starts that does not pay.
const AS_GOOD: f64 = 1.05;
/// The groups of the last run stay while they are at most this much slower.
const STILL_GOOD: f64 = 1.1;
/// The milliseconds that groups must save over one process, which runs in the project's own order.
const WORTH: f64 = 250.0;

/// Some files in one process, and how long they take.
#[derive(Debug, Clone, Default)]
struct Group {
    ms: f64,
    files: BTreeSet<String>,
}

impl Group {
    fn add(&mut self, other: Self) {
        self.ms += other.ms;
        self.files.extend(other.files);
    }
}

/// The groups of `files` over at most `width` processes, each of which takes `start` milliseconds
/// beside its files: the fewest whose slowest one ends as early as the best split's. `last` are the
/// groups of the run before, kept while they are still good, because a file that fails beside the
/// files it passed with has a failure of its own.
pub(crate) fn groups(
    files: &BTreeMap<String, FileRecord>,
    start: f64,
    width: u32,
    last: &[Vec<String>],
) -> Vec<Vec<String>> {
    let units = units(files);
    let empty = |count: usize| {
        vec![
            Group {
                ms: start,
                ..Group::default()
            };
            count
        ]
    };
    let most = (width as usize).min(units.len());
    let splits: Vec<_> = (1..=most)
        .map(|count| spread(&units, empty(count)))
        .collect();
    let best = splits
        .iter()
        .map(|split| slowest(split))
        .fold(f64::MAX, f64::min);
    let good = |split: &Vec<Group>| {
        slowest(split) <= best * AS_GOOD || split.len() == 1 && slowest(split) <= best + WORTH
    };
    let fewest = splits.into_iter().find(good).unwrap_or_default();
    let kept = kept(&units, empty(last.len()), last);
    let kept = kept.filter(|kept| kept.len() == fewest.len() && slowest(kept) <= best * STILL_GOOD);
    let split = kept.unwrap_or(fewest).into_iter();
    split
        .map(|group| group.files.into_iter().collect())
        .collect()
}

/// `files` in at most `width` parts that take about the same time.
pub(crate) fn parts(files: &BTreeMap<String, FileRecord>, width: u32) -> Vec<Vec<String>> {
    let units = units(files);
    let count = (width as usize).min(units.len());
    let parts = spread(&units, vec![Group::default(); count]).into_iter();
    parts.map(|part| part.files.into_iter().collect()).collect()
}

fn slowest(split: &[Group]) -> f64 {
    split.iter().map(|group| group.ms).fold(0.0, f64::max)
}

/// Each file with the one it needs, as a piece that no split may cut. The longest comes first.
fn units(files: &BTreeMap<String, FileRecord>) -> Vec<Group> {
    let mut units: Vec<Group> = Vec::new();
    for (name, file) in files {
        let mut unit = Group {
            ms: file.ms,
            files: [name.clone()].into(),
        };
        let near = |other: &mut Group| {
            let needs = |name: &String| {
                files[name]
                    .needs
                    .iter()
                    .any(|need| other.files.contains(need))
            };
            needs(name)
                || other
                    .files
                    .iter()
                    .any(|one| files[one].needs.as_ref() == Some(name))
        };
        units.extract_if(.., near).for_each(|other| unit.add(other));
        units.push(unit);
    }
    units.sort_by(|a, b| b.ms.total_cmp(&a.ms));
    units
}

/// Each piece, the longest first, into the group that then ends earliest.
fn spread(units: &[Group], mut split: Vec<Group>) -> Vec<Group> {
    for unit in units {
        if let Some(group) = split.iter_mut().min_by(|a, b| a.ms.total_cmp(&b.ms)) {
            group.add(unit.clone());
        }
    }
    split
}

/// The last run's groups with today's times, when they still hold every piece whole.
fn kept(units: &[Group], mut split: Vec<Group>, last: &[Vec<String>]) -> Option<Vec<Group>> {
    for unit in units {
        let whole = |files: &Vec<String>| unit.files.iter().all(|file| files.contains(file));
        split[last.iter().position(whole)?].add(unit.clone());
    }
    Some(split)
}

#[cfg(test)]
mod tests;
