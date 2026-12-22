//! Which unit starts next, and which may run beside another one.

use fastgate_base::sync::lock;
use fastgate_queue::Lease;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// The lane that runs with the whole width of the grant.
pub(in super::super) const FIRST: usize = 0;

/// The compiler jobs of the second lane. Those of the first have their memory, so this one gets what
/// they leave of the memory the run's own processes may use. The containers of a gate are part of
/// its grant, but not of that.
pub(in super::super) fn jobs_beside(lease: &Lease) -> usize {
    fastgate_lang_rust::jobs::beside(lease.threads() as usize, lease.runner_memory())
}

/// Calls `work` once with each unit of `order` and its lane. The first lane takes them in that
/// order. A second lane takes the next unit that may run beside the running one: one that builds, in
/// another folder. `places` holds each unit's build folder. A unit without one has nothing beside
/// it, because nobody knows what its tool takes.
pub(super) fn run(
    order: Vec<usize>,
    places: &[Option<PathBuf>],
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
        if places.iter().flatten().collect::<BTreeSet<_>>().len() > 1 {
            // Without a second thread the first lane runs every unit.
            let _ = std::thread::Builder::new().spawn_scoped(scope, || lane(FIRST + 1));
        }
        let _last = Last(&lanes);
        lane(FIRST);
    });
}

/// The end of the first lane, a panic included. No unit starts after it, so the second lane does
/// not wait for one that never comes.
struct Last<'a>(&'a Lanes<'a>);

impl Drop for Last<'_> {
    fn drop(&mut self) {
        lock(&self.0.units).waiting.clear();
        self.0.moved.notify_all();
    }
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
        run(vec![2, 0, 1], &places(&["a", "b", "a"]), |unit, lane| {
            if unit != 0 {
                both.wait();
                lock(&seen).push((unit, lane));
            }
        });
        let mut seen = seen.into_inner().unwrap();
        seen.sort_unstable();
        assert_eq!(seen, [(1, 1), (2, FIRST)], "the longest has the first lane");
    }

    #[test]
    fn units_of_one_folder_and_units_that_build_nothing_run_alone_and_in_order() {
        for names in [["a", "a", "a"], ["", "", ""], ["a", "", "a"]] {
            let (running, seen) = (Mutex::new(()), Mutex::new(Vec::new()));
            run(vec![1, 2, 0], &places(&names), |unit, lane| {
                let _alone = running.try_lock().expect("nothing runs beside it");
                lock(&seen).push((unit, lane));
            });
            let expected = [(1, FIRST), (2, FIRST), (0, FIRST)];
            assert_eq!(seen.into_inner().unwrap(), expected, "{names:?}");
        }
    }

    #[test]
    fn a_panic_in_the_first_lane_ends_the_second_one() {
        // The units left wait for the folder of the one that fails.
        let (both, places) = (Barrier::new(2), places(&["a", "b", "a", "a"]));
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(vec![0, 1, 2, 3], &places, |_, lane| {
                both.wait();
                assert_ne!(lane, FIRST, "a fault in the first lane");
            });
        }));
        assert!(ran.is_err(), "the fault reaches the caller");
    }

    #[test]
    fn a_unit_that_builds_nothing_never_runs_beside_a_build() {
        let running = Mutex::new(Vec::new());
        run(vec![0, 1, 2, 3], &places(&["a", "", "b", ""]), |unit, _| {
            let beside = {
                let mut running = lock(&running);
                running.push(unit);
                running.clone()
            };
            assert!(beside == [unit] || beside.iter().all(|unit| unit % 2 == 0));
            lock(&running).retain(|other| *other != unit);
        });
    }
}

/// Only a run in a slice of its own keeps its containers outside its limit.
#[cfg(all(test, target_os = "linux"))]
mod beside_containers {
    use super::jobs_beside;
    use fastgate_queue::{Probe, Queue, Store};
    use fastgate_schedule::{Limits, Machine, Request, Wait};

    const GIB: u64 = 1 << 30;
    const CASE: &str = "commands::native_check::worker::schedule::lanes::beside_containers::\
        the_second_lane_takes_nothing_of_what_a_gate_keeps_for_its_containers";

    #[test]
    fn the_second_lane_takes_nothing_of_what_a_gate_keeps_for_its_containers() {
        let dir = tempfile::tempdir().unwrap();
        if !Store::uses_private_fixture() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CASE, "--nocapture"])
                .env(fastgate_base::env::PRIVATE_QUEUE_ENV, dir.path())
                .status();
            assert!(status.unwrap().success());
            return;
        }
        let store = Store::at(&dir.path().join("queue")).unwrap();
        let mut queue = Queue::new(store, Limits::test_defaults());
        queue.probe = Probe::Fixed(Machine::fixed(8, 32 * GIB, 32 * GIB));
        queue.cgroups.clear();
        assert!(queue.enclosing_for_run(false).unwrap().is_none());
        let gate = Request::fixture("gate", 6, 97 * GIB / 4);
        let mut lease = queue.admit(gate, Wait::No, &mut |_| {}).unwrap();
        assert_eq!(jobs_beside(&lease), 6, "a gate without containers");
        lease.reserve_copies(12 * GIB).unwrap();
        // 12.25 GiB hold the six jobs of the first lane, one huge crate and four more jobs.
        assert_eq!(jobs_beside(&lease), 4);
        lease.release().unwrap();
    }
}
