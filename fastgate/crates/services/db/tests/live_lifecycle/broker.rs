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

/// The test's own connection as a project's tool, which stops every `CREATE DATABASE` and
/// `DROP DATABASE` on the server where it writes the list of databases, so how many are under way
/// at once is counted and not timed.
struct Halted(Conn);

impl Halted {
    fn new(port: u16, dir: &Path) -> Self {
        let password = fastgate_db::server::read_password(dir).expect("the server's password");
        let target = fastgate_db::server::target(port, &password, ident::MANAGEMENT_DB);
        let mut conn = Conn::connect_as_project(&target).expect("signs in");
        conn.execute("BEGIN; LOCK TABLE pg_database IN SHARE MODE")
            .expect("holds the list of databases");
        Self(conn)
    }

    /// How many statements that start with `verb` wait for the list of databases now.
    fn under_way(&mut self, verb: &str) -> usize {
        // A transaction sees the activity it read first until it asks for a new reading.
        self.0
            .execute("SELECT pg_stat_clear_snapshot()")
            .expect("cleared");
        let ask =
            "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type = 'Lock' AND query LIKE";
        let rows = (self.0.query(&format!("{ask} '{verb} DATABASE%'"))).expect("counted");
        rows[0][0].as_deref().unwrap().parse().unwrap()
    }

    fn go_on(mut self) {
        self.0.execute("COMMIT").expect("lets the list go");
    }
}

/// A session of cases with `connections` each and no hooks, on a lease of its own.
fn plain_cases(root: &Path, connections: u32) -> (fastgate_queue::Lease, Target) {
    let (_, mut db) = scenario(root);
    (db.after_copy, db.before_drop) = (None, None);
    db.connections_per_case = connections;
    let lease = common::admit(&db_dir(), root);
    let target = open(&db, &lease).expect("the session opens");
    (lease, target)
}

/// Every case whose room is held makes and drops its copy beside the others, however many they
/// are: its room pays for its connections to the server, so none of them waits for the broker's few
/// own places.
pub(super) fn cases_that_hold_their_room_copy_at_once(root: &Path) {
    const CASES: usize = 6;
    let (_lease, target) = plain_cases(root, 2);
    let (port, dir) = server_of(&target);
    let target = &target;
    let mut halted = Halted::new(port, &dir);
    let names: Vec<String> = std::thread::scope(|scope| {
        let making: Vec<_> = (0..CASES)
            .map(|_| scope.spawn(|| target.copy(HELPER).expect("a copy").0))
            .collect();
        wait_until(
            || (halted.under_way("CREATE") == CASES).then_some(()),
            || format!("fewer than {CASES} cases made their copies at once"),
        );
        halted.go_on();
        making.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let mut halted = Halted::new(port, &dir);
    std::thread::scope(|scope| {
        for name in &names {
            scope.spawn(move || target.drop(name).expect("dropped"));
        }
        wait_until(
            || (halted.under_way("DROP") == CASES).then_some(()),
            || format!("fewer than {CASES} cases dropped their copies at once"),
        );
        halted.go_on();
    });
    assert!(target.close().is_empty());
}

/// A copy whose connections are all still open has none of its room left for the broker, so its
/// drop keeps one of the broker's own places: more drops at once than places would otherwise take
/// connections that other cases were promised.
pub(super) fn a_copy_that_uses_all_its_room_is_dropped_on_a_brokers_place(root: &Path) {
    let (_lease, target) = plain_cases(root, 1);
    let (port, dir) = server_of(&target);
    let copies: Vec<_> = (0..3)
        .map(|_| target.copy(HELPER).expect("a copy"))
        .collect();
    let _open: Vec<_> = (copies.iter())
        .map(|(_, bound)| connect(&bound.set["DATABASE_URL"]))
        .collect();
    let mut halted = Halted::new(port, &dir);
    std::thread::scope(|scope| {
        for (name, _) in &copies {
            scope.spawn(|| target.drop(name).expect("dropped"));
        }
        wait_until(
            || (halted.under_way("DROP") == 2 && management_waiters(port) > 0).then_some(()),
            || "the third drop did not wait for a place".into(),
        );
        assert_eq!(halted.under_way("DROP"), 2);
        halted.go_on();
    });
    assert!(target.close().is_empty());
}

/// The server is full of cases that use every connection they were promised, while more of them
/// come and go than the broker has places: none is ever refused a connection.
pub(super) fn a_full_server_refuses_no_case_beside_many_copies(root: &Path) {
    const CONNECTIONS: u32 = 2;
    let (_, mut db) = scenario(root);
    (db.after_copy, db.before_drop) = (None, None);
    db.connections_per_case = CONNECTIONS;
    // Five for the superuser, one for the registration, and room for five cases of two.
    db.server.max_connections = 21;
    let lease = common::admit(&db_dir(), root);
    let target = open(&db, &lease).expect("the session opens");
    std::thread::scope(|scope| {
        for _ in 0..10 {
            scope.spawn(|| {
                for _ in 0..8 {
                    let (name, bound) = target.copy(HELPER).expect("a copy");
                    let url = &bound.set["DATABASE_URL"];
                    let held: Vec<_> = (0..CONNECTIONS).map(|_| connect(url)).collect();
                    drop(held);
                    target.drop(&name).expect("dropped");
                }
            });
        }
    });
    assert!(target.close().is_empty());
}
