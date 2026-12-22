//! Which unit starts next, and which may run beside another one.

use fastgate_base::sync::lock;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// The lane that runs with the whole width of the grant.
pub(in super::super) const FIRST: usize = 0;

/// Calls `work` once with each unit of `order` and its lane. The first lane takes them in that
/// order. With `beside`, a second lane takes the next unit that may run beside the running one: one
/// that builds, in another folder. `places` holds each unit's build folder. A unit without one has
/// nothing beside it, because nobody knows what its tool takes.
pub(super) fn run(
    order: Vec<usize>,
    places: &[Option<PathBuf>],
    beside: bool,
    work: impl Fn(usize, usize) + Sync,
) {
    let lanes = Lanes {
        places,
        units: Mutex::new(Units {
            waiting: order,
            running: Vec::new(),
        }),
        moved: Condvar::new(),
    };
    let lane = |lane| {
        while let Some(taken) = lanes.take(lane) {
            work(taken.unit, lane);
        }
    };
    std::thread::scope(|scope| {
        if beside {
            // Without a second thread the first lane runs every unit.
            let _ = std::thread::Builder::new().spawn_scoped(scope, || lane(FIRST + 1));
        }
        lane(FIRST);
    });
}

struct Lanes<'a> {
    places: &'a [Option<PathBuf>],
    units: Mutex<Units>,
    /// A unit started or ended.
    moved: Condvar,
}

struct Units {
    waiting: Vec<usize>,
    running: Vec<usize>,
}

/// A running unit, until it is dropped.
struct Taken<'a> {
    lanes: &'a Lanes<'a>,
    unit: usize,
}

impl Lanes<'_> {
    /// The next unit for `lane`, once one may start; `None` when none is left.
    fn take(&self, lane: usize) -> Option<Taken<'_>> {
        let mut units: MutexGuard<'_, Units> = lock(&self.units);
        while !units.waiting.is_empty() {
            // Only the first lane starts a unit alone, so the longest one gets the whole width.
            if lane == FIRST || !units.running.is_empty() {
                let fits =
                    |unit: &usize| units.running.iter().all(|other| self.apart(*unit, *other));
                if let Some(at) = units.waiting.iter().position(fits) {
                    let unit = units.waiting.remove(at);
                    units.running.push(unit);
                    self.moved.notify_all();
                    return Some(Taken { lanes: self, unit });
                }
            }
            units = self
                .moved
                .wait(units)
                .unwrap_or_else(PoisonError::into_inner);
        }
        None
    }

    fn apart(&self, one: usize, other: usize) -> bool {
        matches!((&self.places[one], &self.places[other]), (Some(one), Some(other)) if one != other)
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        lock(&self.lanes.units)
            .running
            .retain(|unit| *unit != self.unit);
        self.lanes.moved.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Barrier;

    fn places(names: &[&str]) -> Vec<Option<PathBuf>> {
        let place = |name: &&str| (!name.is_empty()).then(|| PathBuf::from(name));
        names.iter().map(place).collect()
    }

    #[test]
    fn a_unit_that_builds_elsewhere_runs_beside_the_first_one() {
        let (both, seen) = (Barrier::new(2), Mutex::new(Vec::new()));
        // Unit 0 builds with unit 2, so unit 1 is the one beside it. Both reach the barrier.
        run(
            vec![2, 0, 1],
            &places(&["a", "b", "a"]),
            true,
            |unit, lane| {
                if unit != 0 {
                    both.wait();
                    lock(&seen).push((unit, lane));
                }
            },
        );
        let mut seen = seen.into_inner().unwrap();
        seen.sort_unstable();
        assert_eq!(seen, [(1, 1), (2, FIRST)], "the longest has the first lane");
    }

    #[test]
    fn units_of_one_folder_and_units_that_build_nothing_run_alone_and_in_order() {
        for (names, beside) in [
            (["a", "a", "a"], true),
            (["", "", ""], true),
            (["a", "", "b"], false),
        ] {
            let (running, seen) = (Mutex::new(()), Mutex::new(Vec::new()));
            run(vec![1, 2, 0], &places(&names), beside, |unit, _| {
                let _alone = running.try_lock().expect("nothing runs beside it");
                lock(&seen).push(unit);
            });
            assert_eq!(seen.into_inner().unwrap(), [1, 2, 0], "{names:?}");
        }
    }

    #[test]
    fn a_unit_that_builds_nothing_never_runs_beside_a_build() {
        let running = Mutex::new(Vec::new());
        run(
            vec![0, 1, 2, 3],
            &places(&["a", "", "b", ""]),
            true,
            |unit, _| {
                let beside = {
                    let mut running = lock(&running);
                    running.push(unit);
                    running.clone()
                };
                assert!(beside == [unit] || beside.iter().all(|unit| unit % 2 == 0));
                lock(&running).retain(|other| *other != unit);
            },
        );
    }
}
