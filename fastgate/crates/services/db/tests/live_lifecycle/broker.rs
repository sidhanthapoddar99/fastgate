//! Two runs that share one server's broker connections: a run that registers while the other's
//! cases are busy waits its turn, and never holds the lock those cases take next.
use super::*;
use fastgate_db::Target;
use fastgate_db::test_fixture::{
    admission_waiters, fill_pool, free_management_places, hold_admissions, hold_schema_place,
    management_waiters, schema_waiters, server_of, server_of_run, wait_until,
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

/// The test's own connection as a project's tool, which stops every statement of one kind on the
/// server at a table that all of them use, so how many are under way at once is counted and not
/// timed.
struct Halted(Conn);

/// Every `CREATE DATABASE` and `ALTER DATABASE` writes this list.
const DATABASES: &str = "pg_database IN SHARE MODE";
/// Every `DROP DATABASE` looks here for what still uses the database.
const DROPS: &str = "pg_subscription IN ACCESS EXCLUSIVE MODE";
/// Every sign-in reads its settings here, once the server has let it in.
const SIGN_INS: &str = "pg_db_role_setting IN ACCESS EXCLUSIVE MODE";

impl Halted {
    fn signed_in(port: u16, dir: &Path) -> Self {
        let password = fastgate_db::server::read_password(dir).expect("the server's password");
        let target = fastgate_db::server::target(port, &password, ident::MANAGEMENT_DB);
        Self(Conn::connect_as_project(&target).expect("signs in"))
    }

    fn new((port, dir): (u16, &Path), table: &str) -> Self {
        let mut halted = Self::signed_in(port, dir);
        halted.halt(table);
        halted
    }

    fn halt(&mut self, table: &str) {
        let lock = format!("BEGIN; LOCK TABLE {table}");
        self.0.execute(&lock).expect("holds the table");
    }

    fn number(&mut self, ask: &str) -> usize {
        // A transaction sees the activity it read first until it asks for a new reading.
        let cleared = self.0.execute("SELECT pg_stat_clear_snapshot()");
        cleared.expect("cleared");
        let rows = self.0.query(ask).expect("counted");
        rows[0][0].as_deref().unwrap().parse().unwrap()
    }

    /// How many statements that start with `words` wait now.
    fn waiting(&mut self, words: &str) -> usize {
        self.number(&format!(
            "SELECT count(*) FROM pg_stat_activity
               WHERE wait_event_type = 'Lock' AND query LIKE '{words}%'"
        ))
    }

    fn go_on(mut self) {
        self.0.execute("COMMIT").expect("lets the table go");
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
    let mut halted = Halted::new((port, &dir), DATABASES);
    let names: Vec<String> = std::thread::scope(|scope| {
        let making: Vec<_> = (0..CASES)
            .map(|_| scope.spawn(|| target.copy(HELPER).expect("a copy").0))
            .collect();
        wait_until(
            || (halted.waiting("CREATE DATABASE") == CASES).then_some(()),
            || format!("fewer than {CASES} cases made their copies at once"),
        );
        halted.go_on();
        making.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let mut halted = Halted::new((port, &dir), DROPS);
    std::thread::scope(|scope| {
        for name in &names {
            scope.spawn(move || target.drop(name).expect("dropped"));
        }
        wait_until(
            || (halted.waiting("DROP DATABASE") == CASES).then_some(()),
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
    let mut halted = Halted::new((port, &dir), DROPS);
    std::thread::scope(|scope| {
        for (name, _) in &copies {
            scope.spawn(|| target.drop(name).expect("dropped"));
        }
        wait_until(
            || (halted.waiting("DROP DATABASE") == 2 && management_waiters(port) > 0).then_some(()),
            || "the third drop did not wait for a place".into(),
        );
        assert_eq!(halted.waiting("DROP DATABASE"), 2);
        halted.go_on();
    });
    assert!(target.close().is_empty());
}

/// The room of a case can go to the next one as soon as it is returned, so the drop that returns it
/// holds one of the broker's own places by then.
pub(super) fn a_room_is_returned_on_a_brokers_place(root: &Path) {
    const CASES: usize = 3;
    let (_lease, target) = plain_cases(root, 2);
    let (port, dir) = server_of(&target);
    let copies: Vec<_> = (0..CASES)
        .map(|_| target.copy(HELPER).expect("a copy").0)
        .collect();
    let mut halted = Halted::new((port, &dir), DROPS);
    let mut reader = Halted::signed_in(port, &dir);
    let mut reserved = || reader.number("SELECT sum(connections) FROM fastgate_runs");
    std::thread::scope(|scope| {
        for name in &copies {
            scope.spawn(|| target.drop(name).expect("dropped"));
        }
        wait_until(
            || (halted.waiting("DROP DATABASE") == CASES).then_some(()),
            || format!("fewer than {CASES} cases dropped their copies at once"),
        );
        let before = reserved();
        let busy = free_management_places(port);
        assert_eq!(busy.len(), 2, "every drop left its place");
        halted.go_on();
        wait_until(
            || (management_waiters(port) > 0 || reserved() < before).then_some(()),
            || "no drop came to return its room".into(),
        );
        assert_eq!(reserved(), before, "a room went back with no place held");
        drop(busy);
    });
    assert!(target.close().is_empty());
}

/// No case pays for a standby copy, so the drop of one that could not be made keeps its place.
pub(super) fn a_standby_copy_that_fails_is_dropped_on_a_brokers_place(root: &Path) {
    let (_, mut db) = scenario(root);
    (db.after_copy, db.before_drop) = (None, None);
    let options = fastgate_db::SessionOptions {
        capacity: Some(fastgate_db::Capacity {
            test_threads: 2,
            connections_per_case: 2,
        }),
        pool_copies: 1,
        ..Default::default()
    };
    let session = common::open_with(&db_dir(), &db, &options).expect("a sized session");
    let (port, dir) = server_of_run(&session.file);
    let mut halted = Halted::new((port, &dir), DROPS);
    let mut broken = session.file.clone();
    broken.schemas = vec!["test_missing".into()];
    let close = fill_pool(&broken);
    wait_until(
        || (halted.waiting("DROP DATABASE") == 1).then_some(()),
        || "the copy that could not be made was not dropped".into(),
    );
    assert_eq!(
        free_management_places(port).len(),
        1,
        "the drop left its place"
    );
    halted.go_on();
    let failed = close().expect_err("the pool could not make its copy");
    assert!(failed.cause.contains("rename its schemas"), "{failed:?}");
    assert!(session.close().failures.is_empty());
}

/// A small server on which a case can leave a prepared transaction: five connections for the
/// superuser, one for the registration, and fifteen for cases.
fn small_server(db: &mut Database) {
    db.server.max_connections = 21;
    db.server.settings = vec!["max_prepared_transactions=2".into()];
}

/// From the moment a drop counts on a case's room, the case opens no more connections, however long
/// the drop takes to end what the case left.
pub(super) fn a_copy_takes_no_connection_once_its_drop_uses_its_room(root: &Path) {
    let (_, mut db) = scenario(root);
    (db.after_copy, db.before_drop) = (None, None);
    db.connections_per_case = 2;
    small_server(&mut db);
    let lease = common::admit(&db_dir(), root);
    let target = open(&db, &lease).expect("the session opens");
    let (port, _) = server_of(&target);
    let (name, bound) = target.copy(HELPER).expect("a copy");
    let url = &bound.set["DATABASE_URL"];
    connect(url)
        .execute("BEGIN; SELECT pg_current_xact_id(); PREPARE TRANSACTION 'left'")
        .expect("prepared");
    let inside = hold_schema_place(port);
    std::thread::scope(|scope| {
        scope.spawn(|| target.drop(&name).expect("dropped"));
        wait_until(
            || (schema_waiters(port) > 0).then_some(()),
            || "the drop did not come to the prepared transaction".into(),
        );
        assert_eq!(free_management_places(port).len(), 2, "the room pays");
        let refused = common::try_connect(url).err().expect("the door is closed");
        assert!(refused.to_string().contains("53300"), "{refused}");
        drop(inside);
    });
    assert!(target.close().is_empty());
}

/// A client that the server let in just before the door closed is in no statistics yet, and still
/// counts: the drop of its copy keeps its place.
pub(super) fn a_client_still_signing_in_uses_its_copys_room(root: &Path) {
    let (_lease, target) = plain_cases(root, 1);
    let (port, dir) = server_of(&target);
    let (name, bound) = target.copy(HELPER).expect("a copy");
    let url = &bound.set["DATABASE_URL"];
    let mut sign_ins = Halted::signed_in(port, &dir);
    let mut door = Halted::new((port, &dir), DATABASES);
    std::thread::scope(|scope| {
        scope.spawn(|| target.drop(&name).expect("dropped"));
        wait_until(
            || (door.waiting("BEGIN; ALTER DATABASE") == 1).then_some(()),
            || "the drop did not come to the door".into(),
        );
        sign_ins.halt(SIGN_INS);
        // The drop may end this session before its sign-in is answered.
        scope.spawn(|| drop(common::try_connect(url)));
        let entering = "SELECT count(*) FROM pg_locks
             WHERE NOT granted AND relation = 'pg_db_role_setting'::regclass";
        wait_until(
            || (door.number(entering) == 1).then_some(()),
            || "the client did not come past the door".into(),
        );
        door.go_on();
        wait_until(
            || (sign_ins.waiting("DROP DATABASE") == 1).then_some(()),
            || "the drop did not wait for the client".into(),
        );
        assert_eq!(
            free_management_places(port).len(),
            1,
            "the client uses the room"
        );
        sign_ins.go_on();
    });
    assert!(target.close().is_empty());
}

/// The server is full of cases that use every connection they were promised, while more of them
/// come and go than the broker has places: none is ever refused a connection.
pub(super) fn a_full_server_refuses_no_case_beside_many_copies(root: &Path) {
    const CASES: usize = 20;
    const ROUNDS: usize = 12;
    for connections in [1, 2] {
        let (_, mut db) = scenario(root);
        (db.after_copy, db.before_drop) = (None, None);
        db.connections_per_case = connections;
        small_server(&mut db);
        let lease = common::admit(&db_dir(), root);
        let target = open(&db, &lease).expect("the session opens");
        std::thread::scope(|scope| {
            for _ in 0..CASES {
                scope.spawn(|| {
                    for _ in 0..ROUNDS {
                        let (name, bound) = target.copy(HELPER).expect("a copy");
                        let url = &bound.set["DATABASE_URL"];
                        let held: Vec<_> = (0..connections).map(|_| connect(url)).collect();
                        drop(held);
                        target.drop(&name).expect("dropped");
                    }
                });
            }
        });
        assert!(target.close().is_empty());
    }
}
