//! Two runs that share one server's broker connections: a run that registers while the other's
//! cases are busy waits its turn, and never holds the lock those cases take next.
use super::*;
use fastgate_db::Target;
use fastgate_db::test_fixture::{
    admission_waiters, free_management_places, hold_admissions, management_waiters, server_of,
    wait_until,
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

/// A target's cleanup runs past its deadline, often because the target ran to it, so a close that
/// meets other runs holding the broker's connections waits for one within its own grace, and
/// strands nothing; every step of it, the drop of a copy its case left included, reads that one
/// deadline.
pub(super) fn a_close_past_the_deadline_waits_for_a_busy_place(root: &Path) {
    let (_, db) = scenario(root);
    let lease = common::admit(&db_dir(), root);
    let share = (
        &lease,
        common::maintain_borrower as fastgate_db::BorrowerMaintenance,
    );
    let until = Instant::now() + Duration::from_secs(10);
    let target = Target::open(&db_dir(), &db, share, Default::default(), until, drop)
        .expect("the session opens on the built template");
    let (port, _) = server_of(&target);
    // A copy its case left: the close drops it through the session's own run file.
    let _left = target.copy(HELPER).expect("a copy");
    wait_until(
        || (Instant::now() >= until).then_some(()),
        || "the target's deadline did not pass".into(),
    );
    let busy = free_management_places(port);
    let closed = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let (target, closed) = (&target, &closed);
        let ending = scope.spawn(move || {
            let faults = target.close();
            closed.store(true, std::sync::atomic::Ordering::Release);
            faults
        });
        wait_until(
            || {
                let done = closed.load(std::sync::atomic::Ordering::Acquire);
                (done || management_waiters(port) > 0).then_some(())
            },
            || "the close neither waited nor ended".into(),
        );
        assert!(
            !closed.load(std::sync::atomic::Ordering::Acquire),
            "the close ended without waiting for a busy place"
        );
        drop(busy);
        let faults = ending.join().unwrap();
        assert!(
            faults.is_empty(),
            "the close waited for its place: {faults:?}"
        );
    });
}
