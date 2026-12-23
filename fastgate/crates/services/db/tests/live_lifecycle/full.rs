//! A full server: every room is reserved and every connection the cases were promised is open, and
//! so is every connection the broker and its watcher can have at once. No case is ever refused.
use super::*;
use fastgate_db::Target;
use fastgate_db::test_fixture::{
    free_management_places, joined, run_file_of, server_of, server_of_run, width_of,
};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::Instant;

/// The places of the broker's own connections, and the watcher's one.
const BROKER: usize = 5;
/// The connections of each case's room: those the case may hold, and one of the broker's.
const EACH: u32 = 2;

/// A server of 24 connections, in a session whose cases may hold [`EACH`]. Beside the broker's own
/// and the hold of the session, 18 are left: six rooms of three.
fn small(root: &Path) -> Database {
    let (_, mut db) = scenario(root);
    (db.after_copy, db.before_drop) = (None, None);
    db.connections_per_case = EACH;
    db.server.max_connections = 24;
    db
}

fn open(db: &Database, lease: &fastgate_queue::Lease) -> Target {
    let share = (
        lease,
        common::maintain_borrower as fastgate_db::BorrowerMaintenance,
    );
    let until = Instant::now() + Duration::from_secs(120);
    Target::open(&db_dir(), db, share, Default::default(), until, drop).expect("a session")
}

/// `count` connections as the broker, beside those it opens itself.
fn as_the_broker((port, dir): &(u16, PathBuf), count: usize) -> Vec<Conn> {
    let password = fastgate_db::server::read_password(dir).expect("the server's password");
    let target = fastgate_db::server::target(*port, &password, ident::MANAGEMENT_DB);
    let connect = |_| Conn::connect_as_project(&target).expect("the broker gets in");
    (0..count).map(connect).collect()
}

/// Opens all that the rooms of the copies at `urls` pay for beside all of the broker's own, whose
/// places the test holds, so whoever waits for room opens none meanwhile.
fn use_everything(server: &(u16, PathBuf), urls: &[String]) {
    let mut places = Vec::new();
    wait_until(
        || {
            places.extend(free_management_places(server.0));
            (places.len() == 2).then_some(())
        },
        || "a waiting broker keeps its place".into(),
    );
    let _broker = as_the_broker(server, BROKER + urls.len());
    let every = urls
        .iter()
        .flat_map(|url| std::iter::repeat_n(url, EACH as usize));
    let _cases: Vec<Conn> = every
        .enumerate()
        .map(|(n, url)| {
            common::try_connect(url)
                .unwrap_or_else(|e| panic!("connection {n} of the cases was refused: {e}"))
        })
        .collect();
}

fn copy(target: &Target) -> (String, String) {
    let (name, bound) = target.copy(HELPER).expect("a copy");
    (name, bound.set["DATABASE_URL"].clone())
}

/// Nothing comes while the server is full.
fn still_waits<T>(answer: &Receiver<T>, what: &str) {
    let early = answer.recv_timeout(Duration::from_secs(2));
    assert!(matches!(early, Err(RecvTimeoutError::Timeout)), "{what}");
}

const SOON: Duration = Duration::from_secs(60);

pub(super) fn every_case_of_a_full_server_opens_its_last_connection(root: &Path) {
    let db = small(root);
    let lease = common::admit(&db_dir(), root);
    let target = &open(&db, &lease);
    let server = server_of(target);
    let copies: Vec<_> = (0..6).map(|_| copy(target)).collect();
    std::thread::scope(|scope| {
        let (sent, seventh) = channel();
        scope.spawn(move || sent.send(copy(target)).unwrap());
        still_waits(&seventh, "a seventh room was given");
        let urls: Vec<String> = copies.iter().map(|(_, url)| url.clone()).collect();
        use_everything(&server, &urls);
        for (name, _) in &copies {
            target.drop(name).expect("dropped");
        }
        let (name, _) = seventh.recv_timeout(SOON).expect("room for the seventh");
        target.drop(&name).expect("dropped");
    });
    assert!(target.close().is_empty());
}

/// Every process that joins the server holds it with a connection of its own, from before its
/// session is registered. The rooms leave that connection out, whoever comes first.
pub(super) fn a_hold_on_the_server_takes_no_connection_of_a_case(root: &Path) {
    let db = small(root);
    let lease = common::admit(&db_dir(), root);
    let target = &open(&db, &lease);
    let server = server_of(target);
    let hold = || fastgate_db::server::ensure(&db_dir(), &db.server).expect("joins the server");
    let held: Vec<_> = (0..3).map(|_| hold()).collect();
    let mut copies: Vec<_> = (0..5).map(|_| copy(target)).collect();
    std::thread::scope(|scope| {
        let (sent, sixth) = channel();
        scope.spawn(move || sent.send(copy(target)).unwrap());
        still_waits(&sixth, "a room was made of what three processes hold");
        let urls: Vec<String> = copies.iter().map(|(_, url)| url.clone()).collect();
        use_everything(&server, &urls);
        drop(held);
        copies.push(sixth.recv_timeout(SOON).expect("room for the sixth"));

        let (sent, late) = channel();
        scope.spawn(move || {
            drop(hold());
            sent.send(()).unwrap();
        });
        still_waits(&late, "a hold took a connection of a full server");
        let urls: Vec<String> = copies.iter().map(|(_, url)| url.clone()).collect();
        use_everything(&server, &urls);
        for (name, _) in &copies {
            target.drop(name).expect("dropped");
        }
        late.recv_timeout(SOON).expect("room for the hold");
    });
    assert!(target.close().is_empty());
}

/// A run that reserves for all of its cases at once counts the holds of its starter and of the
/// command it admits.
pub(super) fn a_run_of_the_whole_server_leaves_room_for_both_its_holds(root: &Path) {
    let session = common::open(&db_dir(), &small(root)).expect("a run of its own");
    let file = &session.file;
    let rooms = width_of(file) * (file.connection_limit + 1);
    let server = server_of_run(file);
    let used = as_the_broker(&server, BROKER + rooms as usize);
    let command = joined(file).expect("the command holds the server too");
    drop((command, used));
    assert!(session.close().failures.is_empty());
}

/// A command that comes to a server whose rooms one run reserved whole, such as the run it stands
/// inside, is refused at once: the queue has no share of the server left for it, and no wait would
/// make one.
pub(super) fn a_run_beside_one_of_the_whole_server_is_refused_at_once(root: &Path) {
    let db = small(root);
    let session = common::open(&db_dir(), &db).expect("a run of its own");
    let began = Instant::now();
    let refused = common::open(&db_dir(), &db);
    let took = began.elapsed();
    assert!(refused.is_err(), "both runs got the whole server");
    assert!(took < Duration::from_secs(30), "it stood for {took:?}");
    assert!(session.close().failures.is_empty());
}

/// The process that returns a run's rooms is killed while the server works on two of the returns.
/// Its last statements still take effect, and its connections end when the server sees that it is
/// gone. The run's own close returns the rest, and a second run then gets every connection of the
/// server, one of the cases' or the broker's, and is refused none.
pub(super) fn a_run_killed_as_its_rooms_go_back_takes_none_of_the_next_ones(root: &Path) {
    let db = small(root);
    let leases = [(); 2].map(|()| common::admit(&db_dir(), root));
    let first = &open(&db, &leases[0]);
    let server = server_of(first);
    let copies: Vec<_> = (0..6).map(|_| copy(first)).collect();
    let mut halted = broker::Halted::new((server.0, &server.1), broker::RETURNS);
    let mut returning = std::process::Command::new(me());
    returning
        .args(helper_args(HELPER))
        .env("FG_HELPER", "drops")
        .env("FG_RUN_FILE", run_file_of(first));
    let mut returning = Starter::spawn(&mut returning, &home().marks());
    returning.wait_for_state("two rooms to go back", || {
        (halted.waiting("UPDATE fastgate_runs") == 2).then_some(())
    });
    returning.child.kill().expect("killed");
    returning.child.wait().expect("reaped");
    halted.go_on();
    std::thread::scope(|scope| {
        let closing = scope.spawn(|| first.close());
        let second = open(&db, &leases[1]);
        let next: Vec<_> = copies.iter().map(|_| copy(&second)).collect();
        let urls: Vec<String> = next.iter().map(|(_, url)| url.clone()).collect();
        use_everything(&server, &urls);
        let faults = closing.join().unwrap();
        assert!(faults.is_empty(), "{faults:?}");
        for (name, _) in &next {
            second.drop(name).expect("dropped");
        }
        assert!(second.close().is_empty());
    });
}
