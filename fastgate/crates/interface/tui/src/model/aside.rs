//! The rows of narrowed runs, those given `--filter` or `--case`, that the toggle leaves out.
//! While they are hidden, the held document has none of them, so every page's sums leave them
//! out by the same rule. Each row keeps its place, so showing them restores the document exactly.

use fastgate_status::{Bucket, CommandDay, Part, StarterSums, Status, TargetDay};

/// The rows taken out of the document, each with its place in its list.
#[derive(Debug, Default)]
pub(crate) struct Aside {
    days: Vec<(usize, CommandDay)>,
    targets: Vec<(usize, TargetDay)>,
    hours: Vec<(usize, Bucket)>,
    buckets: Vec<(usize, Bucket)>,
    starters: Vec<(usize, StarterSums)>,
}

impl Aside {
    /// Takes out of `doc` what the toggle leaves out: with narrowed runs hidden, every row of
    /// them, and the sums of each starter that count them; with them shown, the starter sums
    /// that count full runs only, because those of every run stand for them then.
    pub(crate) fn take(doc: &mut Status, shown: bool) -> Self {
        let mut aside = Self::default();
        if let Some(Part::Read(c)) = &mut doc.commands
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
        aside
    }

    /// Puts every row back in the place it was taken from.
    pub(crate) fn give(self, doc: &mut Status) {
        if let Some(Part::Read(c)) = &mut doc.commands {
            join(&mut c.days, self.days);
            join(&mut c.targets, self.targets);
        }
        if let Part::Read(a) = &mut doc.activity {
            join(&mut a.hours, self.hours);
            join(&mut a.days, self.buckets);
            join(&mut a.starters, self.starters);
        }
    }

    /// The narrowed commands set aside, of the days and projects `counted` lets through.
    pub(crate) fn commands(&self, counted: impl Fn(&CommandDay) -> bool) -> u64 {
        let days = self.days.iter().map(|(_, d)| d).filter(|d| counted(d));
        days.map(|d| u64::from(d.passed + d.failed + d.not_run + d.interrupted))
            .sum()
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
mod tests {
    use super::*;

    #[test]
    fn rows_taken_out_go_back_to_their_places() {
        let mut rows = vec![1, 2, 3, 4, 5, 6];
        let taken = split(&mut rows, |n| n % 2 == 0);
        assert_eq!(rows, [1, 3, 5]);
        assert_eq!(taken, [(1, 2), (3, 4), (5, 6)]);
        join(&mut rows, taken);
        assert_eq!(rows, [1, 2, 3, 4, 5, 6]);
        let taken = split(&mut rows, |n| *n < 3);
        join(&mut rows, taken);
        assert_eq!(rows, [1, 2, 3, 4, 5, 6]);
    }
}
