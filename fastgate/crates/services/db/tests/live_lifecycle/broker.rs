//! Two runs that share one server's broker connections: a run that registers while the other's
//! cases are busy waits its turn, and never holds the lock those cases take next.
use super::*;
use fastgate_db::Target;
use fastgate_db::test_fixture::{
    admission_waiters, free_management_places, hold_admissions, server_of, wait_until,
};
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn open(db: &Database, lease: &fastgate_queue::Lease) -> fastgate_diag::Result<Target> {
    let share = (
        lease,
        common::maintain_borrower as fastgate_db::BorrowerMaintenance,
    );
    let until = Instant::now() + Duration::from_secs(120);
    Target::open(&db_dir(), db, share, Default::default(), until, drop)
}

/// The test plays the first run's busy cases: one holds the server's admissions lock while it
/// reserves its room, and the others hold every free management connection. A second run that
/// registers meanwhile must get the lock back to them once it has a connection of its own, as a
/// case does, and then register; with the lock taken first it would hold the lock while it waits
/// for a connection the cases hold while they wait for the lock, and one of the two would stop.
pub(super) fn a_run_that_registers_beside_busy_cases_waits_its_turn(root: &Path) {
    let (_, db) = scenario(root);
    let lease = common::admit(&db_dir(), root);
    let first = open(&db, &lease).expect("the first run's session");
    let (port, dir) = server_of(&first);
    let reserving = hold_admissions(&dir);
    std::thread::scope(|scope| {
        let (sent, second) = mpsc::channel();
        let (db, lease) = (&db, &lease);
        scope.spawn(move || sent.send(open(db, lease)).unwrap());
        wait_until(
            || (admission_waiters(&dir) > 0).then_some(()),
            || "the second run did not reach the admissions lock".into(),
        );
        let busy = free_management_places(port);
        drop(reserving);
        let (relocked, again) = mpsc::channel();
        let dir = dir.clone();
        scope.spawn(move || relocked.send(hold_admissions(&dir)).unwrap());
        let again = again
            .recv_timeout(Duration::from_secs(10))
            .expect("the second run kept the admissions lock while it waited for a connection");
        drop((again, busy));
        let second = second
            .recv_timeout(Duration::from_secs(60))
            .expect("the second run registers once the cases let go")
            .expect("the second run waits its turn and never stops for it");
        assert!(second.close().is_empty());
    });
    assert!(first.close().is_empty());
}
