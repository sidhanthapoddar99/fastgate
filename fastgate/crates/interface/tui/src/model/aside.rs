//! The rows that the toggles leave out: those of narrowed runs, given `--filter` or `--case`, and
//! those of projects in temporary folders. While they are hidden, the held document has none of
//! them, so every page's lists, filters and sums leave them out by the same rule. Each row keeps
//! its place, so showing them restores the document exactly.

mod projects;

use fastgate_status::{Bucket, CommandDay, Part, StarterSums, Status, TargetDay};
use projects::Projects;
use std::collections::BTreeSet;

/// What the toggles leave out now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Left {
    /// Narrowed runs are shown.
    pub(crate) narrowed: bool,
    /// The projects that are hidden, by ID.
    pub(crate) projects: BTreeSet<String>,
}

/// The rows taken out of the document, each with its place in its list.
#[derive(Debug, Default)]
pub(crate) struct Aside {
    /// What they were taken out for. `None`: nothing was.
    left: Option<Left>,
    /// `None` while no project is hidden, so the parts that only they are taken out of stay the
    /// reader's own.
    projects: Option<Projects>,
    days: Vec<(usize, CommandDay)>,
    targets: Vec<(usize, TargetDay)>,
    hours: Vec<(usize, Bucket)>,
    buckets: Vec<(usize, Bucket)>,
    starters: Vec<(usize, StarterSums)>,
}

impl Aside {
    /// Takes out of `doc` what the toggles leave out: every row of a hidden project; with narrowed
    /// runs hidden, every row of them, and the sums of each starter that count them; with them
    /// shown, the starter sums that count full runs only, because those of every run stand for
    /// them then.
    pub(crate) fn take(doc: &mut Status, left: Left) -> Self {
        let mut aside = Self {
            // First, so what the narrowed runs count is of the projects shown.
            projects: (!left.projects.is_empty()).then(|| Projects::take(doc, &left.projects)),
            ..Self::default()
        };
        let shown = left.narrowed;
        if let Part::Read(c) = &mut doc.commands
            && !shown
        {
            aside.days = split(&mut c.days, |d| d.narrowed);
            aside.targets = split(&mut c.targets, |d| d.narrowed);
        }
        if let Part::Read(a) = &mut doc.activity {
            if !shown {
                aside.hours = split(&mut a.hours, |b| b.narrowed);
                aside.buckets = split(&mut a.days, |b| b.narrowed);
            }
            aside.starters = split(&mut a.starters, |s| s.narrowed != shown);
        }
        aside.left = Some(left);
        aside
    }

    /// Puts every row back in the place it was taken from.
    pub(crate) fn give(self, doc: &mut Status) {
        if let Part::Read(c) = &mut doc.commands {
            join(&mut c.days, self.days);
            join(&mut c.targets, self.targets);
        }
        if let Part::Read(a) = &mut doc.activity {
            join(&mut a.hours, self.hours);
            join(&mut a.days, self.buckets);
            join(&mut a.starters, self.starters);
        }
        if let Some(projects) = self.projects {
            projects.give(doc);
        }
    }

    /// Whether these rows were taken out for just this.
    pub(crate) fn is_for(&self, left: &Left) -> bool {
        self.left.as_ref() == Some(left)
    }

    /// The projects that are hidden.
    pub(crate) fn hidden(&self) -> impl ExactSizeIterator<Item = &String> {
        const NONE: &BTreeSet<String> = &BTreeSet::new();
        self.left
            .as_ref()
            .map_or(NONE, |left| &left.projects)
            .iter()
    }

    /// Whether this project is hidden.
    pub(crate) fn hides(&self, project: &str) -> bool {
        self.left
            .as_ref()
            .is_some_and(|left| left.projects.contains(project))
    }

    /// The narrowed commands set aside, of the days and projects `counted` lets through.
    pub(crate) fn commands(&self, counted: impl Fn(&CommandDay) -> bool) -> u64 {
        let days = self.days.iter().map(|(_, d)| d).filter(|d| counted(d));
        days.map(crate::model::totals::commands_of).sum()
    }
}

/// Moves the rows `out` picks out of `rows`, keeping the order of both and each one's place.
fn split<T>(rows: &mut Vec<T>, out: impl Fn(&T) -> bool) -> Vec<(usize, T)> {
    let mut taken = Vec::new();
    let mut kept = Vec::with_capacity(rows.len());
    for (at, row) in std::mem::take(rows).into_iter().enumerate() {
        match out(&row) {
            true => taken.push((at, row)),
            false => kept.push(row),
        }
    }
    *rows = kept;
    taken
}

/// Puts the rows `split` took back where each stood.
fn join<T>(rows: &mut Vec<T>, taken: Vec<(usize, T)>) {
    if taken.is_empty() {
        return;
    }
    let mut kept = std::mem::take(rows).into_iter();
    let mut taken = taken.into_iter().peekable();
    let whole = kept.len() + taken.len();
    let mut all = Vec::with_capacity(whole);
    for at in 0..whole {
        let next = match taken.next_if(|(place, _)| *place == at) {
            Some((_, row)) => Some(row),
            None => kept.next(),
        };
        all.extend(next);
    }
    // A place past the end, which `split` never gives, still loses no row.
    all.extend(taken.map(|(_, row)| row));
    *rows = all;
}

#[cfg(test)]
mod tests;
