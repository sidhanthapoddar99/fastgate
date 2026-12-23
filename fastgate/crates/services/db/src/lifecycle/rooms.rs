//! What a case's room pays for while its copy is made and dropped, against a server that lets go of
//! a connection late and broker places that others hold.

use super::*;
use crate::lock::Held;
use crate::target::{Stranded, Within};
use crate::wire::fake_server::FakeServer;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// What the runs have reserved on the fake server, and the places of the broker that a test holds.
#[derive(Clone, Default)]
struct Desk {
    charged: Arc<Mutex<i64>>,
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

    /// The server's answer to `sql`.
    fn answer(&self, sql: &str) -> Vec<crate::wire::Row> {
        let row = |values: &[&str]| values.iter().map(|v| Some((*v).to_owned())).collect();
        if let Some((_, change)) = sql.split_once("connections = connections + ") {
            let change = change.split_once(' ').unwrap().0;
            *self.charged.lock().unwrap() += change.parse::<i64>().unwrap();
        }
        match sql {
            _ if sql.contains("WITH owned_role") => vec![row(&["t", "t", "t", "f", "f"])],
            _ if sql.contains("pg_stat_get_db_numbackends") => vec![row(&["0"]), row(&["0"])],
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
        unended: Default::default(),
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
    assert!(cleanup(&rf, &lease).result.is_err(), "no place came free");
    assert_eq!(desk.charged(), 0);
    // The next case's work has a deadline of its own, and the others let their places go.
    desk.places.lock().unwrap().clear();
    let until = Some(Instant::now() + Duration::from_secs(30));
    let again = crate::server::admin::within(until, || cleanup(&rf, &lease).result);
    assert!(again.is_ok(), "{again:?}");
    assert_eq!(desk.charged(), -5, "the room stays charged for good");
}

/// A connection that the server has not let go of, and that no place pays for, may still be open
/// when the next case gets the room, so the room goes back without it.
#[test]
fn a_room_goes_back_without_a_connection_that_may_still_be_open() {
    let dir = tempfile::tempdir().expect("dir");
    let desk = Desk::default();
    let answers = desk.clone();
    let (let_go, gate) = mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let server = FakeServer::start_with_goodbye(
        "secret",
        move |sql| answers.answer(sql),
        move |last| {
            if last == "SELECT 'slow to end'" {
                let _ = gate.lock().unwrap().recv();
            }
        },
    );
    let (rf, _) = run_on(dir.path(), server.port, Duration::from_millis(100));
    let mut conn = management(&rf, 0).expect("signs in");
    conn.execute("SELECT 'slow to end'").unwrap();
    conn.leave_place(&rf.unended());
    desk.take_places(server.port);
    assert!(capacity::leave_room(conn).is_err());
    desk.places.lock().unwrap().clear();
    let until = Some(Instant::now() + Duration::from_secs(30));
    let next = crate::server::admin::within(until, || management(&rf, 0)).expect("signs in");
    let next = capacity::before_return(&rf, next).expect("the place it holds");
    capacity::give_back(&rf, next).expect("the room goes back");
    assert_eq!(desk.charged(), -4, "all of it but the open connection");
    drop(let_go);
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
