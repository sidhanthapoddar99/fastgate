//! What a case's room pays for while its copy is made and dropped, against a server that lets go of
//! a connection late and broker places that others hold.

use super::*;
use crate::lock::Held;
use crate::target::{Stranded, Within};
use crate::wire::fake_server::FakeServer;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What the runs have reserved on the fake server, the names of the connections it still shows, and
/// the places of the broker that a test holds.
#[derive(Clone, Default)]
struct Desk {
    charged: Arc<Mutex<i64>>,
    open: Arc<Mutex<Vec<String>>>,
    places: Arc<Mutex<Vec<Held>>>,
}

impl Desk {
    fn charged(&self) -> i64 {
        *self.charged.lock().unwrap()
    }

    /// Takes every management place of the server at `port`, as other runs' cases do.
    fn take_places(&self, port: u16) {
        let directory = crate::lock::admission_dir().unwrap();
        let taken = (0..2).map(|index| {
            let place = directory.join(format!("postgres-{port}-{index}.lock"));
            crate::lock::acquire(&place, crate::lock::Mode::Exclusive).unwrap()
        });
        let taken: Vec<_> = taken.collect();
        self.places.lock().unwrap().extend(taken);
    }

    /// One row for each connection that the question asks for: the broker's, by a copy's name or by
    /// the start of its run's names.
    fn shown(&self, sql: &str) -> Vec<crate::wire::Row> {
        assert!(sql.contains("usename = 'fastgate'"), "{sql}");
        let asked = sql.rsplit('\'').nth(1).expect("a name");
        let open = self.open.lock().unwrap();
        let of_it = open.iter().filter(|name| name.starts_with(asked));
        of_it.map(|_| vec![Some("t".into())]).collect()
    }

    /// The server's answer to `sql`.
    fn answer(&self, sql: &str) -> Vec<crate::wire::Row> {
        let row = |values: &[&str]| values.iter().map(|v| Some((*v).to_owned())).collect();
        if let Some((_, change)) = sql.split_once("connections = connections + ") {
            let change = change.split_once(' ').unwrap().0;
            *self.charged.lock().unwrap() += change.parse::<i64>().unwrap();
        }
        match sql {
            _ if sql.contains("WITH owned_role") => vec![row(&["t", "t", "t", "f", "f"])],
            _ if sql.contains("pg_terminate_backend") => self.shown(sql),
            _ if sql.contains("current_setting") => vec![row(&["100", "1", "0"])],
            _ if sql.contains("SELECT 1 FROM fastgate_runs") => vec![row(&["1"])],
            _ => Vec::new(),
        }
    }
}

/// The run of a target whose cases reserve their own rooms on the server at `port`, with a lease.
fn run_on(dir: &Path, port: u16, lasts: Duration) -> (RunFile, Lease) {
    let mut rf = RunFile::fixture(dir);
    rf.ports = vec![port];
    rf.password = "secret".into();
    rf.within = Some(Within {
        env: fastgate_base::env::LaunchEnv::default(),
        until: Instant::now() + lasts,
        stranded: Stranded::default(),
    });
    let planned = copy::plan_with(&rf.run, 1, |_| Ok("pw".into())).expect("plan");
    let lease = Lease::new(&planned, 0, None, By::Handout, std::process::id());
    std::fs::create_dir_all(&rf.cases_dir).expect("cases");
    lease.write(&rf.cases_dir).expect("lease");
    (rf, lease)
}

/// A drop that got no place for the room's return in time can be asked again, and then the room
/// goes back.
#[test]
fn a_room_whose_return_got_no_place_goes_back_with_the_next_try() {
    let dir = tempfile::tempdir().expect("dir");
    let desk = Desk::default();
    let (at_drop, port) = (desk.clone(), Arc::new(Mutex::new(0)));
    let known = Arc::clone(&port);
    let first = std::sync::Once::new();
    let server = FakeServer::start("secret", move |sql| {
        if sql.contains("DROP DATABASE") {
            first.call_once(|| at_drop.take_places(*known.lock().unwrap()));
        }
        at_drop.answer(sql)
    });
    *port.lock().unwrap() = server.port;
    let (rf, lease) = run_on(dir.path(), server.port, Duration::from_secs(2));
    lease.keep_spare(&rf.cases_dir);
    assert!(cleanup(&rf, &lease).result.is_err(), "no place came free");
    assert_eq!(desk.charged(), 0);
    // The next case's work has a deadline of its own, and the others let their places go.
    desk.places.lock().unwrap().clear();
    let until = Some(Instant::now() + Duration::from_secs(30));
    let again = crate::server::admin::within(until, || cleanup(&rf, &lease).result);
    assert!(again.is_ok(), "{again:?}");
    assert_eq!(desk.charged(), -5, "the room stays charged for good");
}

fn serving(desk: &Desk) -> FakeServer {
    let answers = desk.clone();
    FakeServer::start("secret", move |sql| answers.answer(sql))
}

/// [`cleanup`] by work that has so long.
fn cleanup_within(rf: &RunFile, lease: &Lease, lasts: Duration) -> fastgate_diag::Result<()> {
    let until = Some(Instant::now() + lasts);
    crate::server::admin::within(until, || cleanup(rf, lease).result)
}

const SHORT: Duration = Duration::from_millis(300);
const LONG: Duration = Duration::from_secs(30);

/// Another copy of the run of `rf`, on `shard`, with its lease.
fn also(rf: &RunFile, shard: usize) -> Lease {
    let planned = copy::plan_with(&rf.run, 1, |_| Ok("pw".into())).expect("plan");
    let lease = Lease::new(&planned, shard, None, By::Handout, std::process::id());
    lease.write(&rf.cases_dir).expect("lease");
    lease
}

/// A connection of the room that the server still shows may take what the next case is promised,
/// so room and lease stay, and the fault says on which server. Another shard's rooms go back
/// meanwhile, and so does this one once the connection is gone.
#[test]
fn a_room_stays_with_the_connection_that_the_server_still_shows() {
    let dir = tempfile::tempdir().expect("dir");
    let (one, other) = (Desk::default(), Desk::default());
    let (first, second) = (serving(&one), serving(&other));
    let (mut rf, lease) = run_on(dir.path(), first.port, LONG);
    rf.ports.push(second.port);
    one.open.lock().unwrap().push(lease.name.clone());
    let stays = cleanup_within(&rf, &lease, SHORT).expect_err("the room is not empty");
    assert!(stays.cause.contains(&first.port.to_string()), "{stays:?}");
    assert!(stays.cause.contains(&lease.name), "{stays:?}");
    cleanup_within(&rf, &also(&rf, 1), LONG).expect("the other shard's room is empty");
    assert_eq!((one.charged(), other.charged()), (0, -5));
    assert!(leased(&rf, &lease.name), "the lease went without its room");
    one.open.lock().unwrap().clear();
    cleanup_within(&rf, &lease, LONG).expect("the room is empty now");
    assert_eq!((one.charged(), other.charged()), (-5, -5));
}

/// The record of a run is what keeps its rooms, so it stays with a connection of one of them. It
/// does not wait for the connections of another run.
#[test]
fn a_run_is_not_forgotten_while_the_server_shows_a_connection_of_it() {
    let dir = tempfile::tempdir().expect("dir");
    let desk = Desk::default();
    let server = serving(&desk);
    let (rf, lease) = run_on(dir.path(), server.port, LONG);
    let mut conn = management(&rf, 0).expect("signs in");
    let mut forget = |run: &str| {
        let until = Some(Instant::now() + SHORT);
        crate::server::admin::within(until, || crate::records::forget_run(&mut conn, run))
    };
    desk.open.lock().unwrap().push(lease.name.clone());
    let stays = forget(&rf.run)
        .expect_err("a connection is left")
        .to_string();
    assert!(stays.contains(&server.port.to_string()), "{stays}");
    forget("fedcba9876543210").expect("nothing of that run is left");
    desk.open.lock().unwrap().clear();
    forget(&rf.run).expect("nothing is left");
}

/// The server has no name yet for a connection that never signed in, so the end of its stream is
/// what frees the room.
#[test]
fn a_room_stays_with_a_sign_in_that_the_server_did_not_end() {
    let dir = tempfile::tempdir().expect("dir");
    let desk = Desk::default();
    let server = serving(&desk);
    let (rf, lease) = run_on(dir.path(), server.port, LONG);
    let hangs = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let mut inside = rf.target(0, &lease.name);
    inside.port = hangs.local_addr().expect("address").port();
    inside.timeout = Duration::from_millis(50);
    assert!(Conn::connect_in_room(&inside, &lease.name).is_err());
    let half = hangs.accept().expect("the client came");
    assert!(cleanup_within(&rf, &lease, SHORT).is_err());
    assert_eq!(desk.charged(), 0);
    drop(half);
    cleanup_within(&rf, &lease, LONG).expect("the sign-in is over");
    assert_eq!(desk.charged(), -5);
}

/// The first drop of a copy works on the connection its room keeps for the broker. A later one
/// cannot know that the first one's is gone, so it waits for a place.
#[test]
fn only_the_first_drop_of_a_copy_needs_no_place() {
    let dir = tempfile::tempdir().expect("dir");
    let desk = Desk::default();
    let (at_drop, came) = (desk.clone(), Arc::new(Mutex::new(false)));
    let seen = Arc::clone(&came);
    let server = FakeServer::start("secret", move |sql| {
        *seen.lock().unwrap() |= sql.contains("DROP DATABASE");
        at_drop.answer(sql)
    });
    let (rf, lease) = run_on(dir.path(), server.port, LONG);
    lease.keep_spare(&rf.cases_dir);
    desk.take_places(server.port);
    assert!(cleanup_within(&rf, &lease, SHORT).is_err(), "no place");
    assert!(std::mem::take(&mut *came.lock().unwrap()), "it waited");
    assert!(cleanup_within(&rf, &lease, SHORT).is_err(), "no place");
    assert!(!*came.lock().unwrap(), "a second one used the room");
}

/// The server took the return and its reply is lost, so nobody knows whether the room went back.
#[test]
fn a_room_whose_return_may_have_landed_strands_its_session() {
    let dir = tempfile::tempdir().expect("dir");
    let desk = Desk::default();
    let answers = desk.clone();
    let server = FakeServer::start("secret", move |sql| {
        let rows = answers.answer(sql);
        assert!(
            !sql.contains("connections + -5"),
            "the connection breaks here, on purpose"
        );
        rows
    });
    let (rf, lease) = run_on(dir.path(), server.port, Duration::from_secs(30));
    assert!(cleanup(&rf, &lease).result.is_err());
    assert!(cleanup(&rf, &lease).result.is_ok(), "nothing is left to do");
    assert_eq!(desk.charged(), -5, "the room went back once");
    let stranded = &rf.within.as_ref().unwrap().stranded;
    assert!(stranded.is_set(), "the session gives no more copies");
}
