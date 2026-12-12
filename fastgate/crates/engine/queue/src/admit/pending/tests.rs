//! A grant reads the machine once under the lock: the reading it planned on also gives the reserve
//! its lease records.

use crate::probe::READS;
use crate::{Probe, Queue, Store};
use fastgate_base::RunId;
use fastgate_base::amount::Amount;
use fastgate_schedule::Wait;
use fastgate_schedule::model::{Kept, Limits, Machine};
use std::cell::Cell;
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn reads() -> usize {
    READS.with(Cell::get)
}

#[test]
fn a_grant_records_the_reserve_of_the_machine_reading_it_planned_on() {
    let dir = tempfile::tempdir().expect("temp");
    let limits = Limits {
        reserve_cpu: Amount::Count(1),
        reserve_memory: Some(Amount::Count(2 * GIB)),
        memory_floor: Amount::Count(GIB),
        disk_floor: Amount::Count(0),
        starve_after: Duration::from_secs(600),
    };
    let mut queue = Queue::new(Store::at(&dir.path().join("queue")).expect("store"), limits);
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    let run = RunId::new("granted").expect("id");
    let request = crate::ticket::fixture(run, dir.path(), "p", "t", 2, GIB);

    let before = reads();
    let lease = queue
        .admit(request, Wait::No, &mut |_| {})
        .expect("a lease");
    assert_eq!(reads() - before, 2, "machine reads for one grant");
    assert_eq!(
        lease.record().kept,
        Some(Kept {
            threads: 1,
            memory: 2 * GIB,
            floor: GIB,
        })
    );
}

/// A waiter sweeps the trees earlier scans claimed before it reads the machine, so a waiter that
/// then finds its own disk below its floor has still ended them.
#[test]
fn a_waiter_whose_disk_check_fails_still_sweeps_the_claimed_orphans() {
    let dir = tempfile::tempdir().expect("temp");
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: None,
        memory_floor: Amount::Count(0),
        disk_floor: Amount::Count(u64::MAX >> 1),
        starve_after: Duration::from_secs(600),
    };
    let mut queue = Queue::new(Store::at(&dir.path().join("queue")).expect("store"), limits);
    queue.scopes = false;
    queue.cgroups.clear();
    queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    // The root filesystem is measured, where a temporary folder may be in memory and is not.
    queue.disk_paths = vec![std::path::PathBuf::from("/")];
    let run = RunId::new("short-of-disk").expect("id");
    let request = crate::ticket::fixture(run, dir.path(), "p", "t", 1, GIB);
    let sweeps = || crate::store::SWEEPS.with(Cell::get);
    let before = sweeps();
    let refused = queue
        .admit(request, Wait::No, &mut |_| {})
        .expect_err("its disk is below the floor");
    assert_eq!(
        refused.code.id,
        fastgate_diag::codes::queue::NEVER_FITS.id,
        "{}",
        refused.cause
    );
    assert_eq!(sweeps() - before, 1, "the claimed trees were swept first");
}
