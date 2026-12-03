use super::{database, db_dir, project};
use fastgate_db::test_fixture::wait_until;
use fastgate_db::wire::Conn;
use fastgate_db::{ident, server, template};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

const LOCK: &str = "fgt_lockcheck";
const SOCKET_TIMEOUT: Duration = Duration::from_millis(750);

pub(super) fn a_long_build_lock_outlasts_the_socket_timeout() {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let s = server::ensure(&db_dir(), &db.server).expect("a server");
    let mut holder = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    holder
        .execute(&format!(
            "SELECT pg_advisory_lock(hashtextextended('fastgate-template:{LOCK}', 0))"
        ))
        .expect("held");
    let mut short = s.target(0, ident::MANAGEMENT_DB);
    short.timeout = SOCKET_TIMEOUT;
    let mut waiter = Conn::connect(&short).expect("signs in");
    let rows = waiter.query("SELECT pg_backend_pid()").expect("waiter PID");
    let pid: u32 = rows[0][0].as_deref().unwrap().parse().expect("numeric PID");

    let (send, receive) = mpsc::sync_channel(1);
    let thread = std::thread::spawn(move || {
        let result = template::wait_build_lock(&mut waiter, LOCK, Duration::from_secs(30));
        let _ = send.send(result);
    });
    wait_for_attempt(&mut holder, pid, &thread);
    assert!(
        matches!(
            receive.recv_timeout(SOCKET_TIMEOUT + Duration::from_millis(250)),
            Err(RecvTimeoutError::Timeout)
        ),
        "the waiter must still be waiting after its own socket timeout while the lock is held"
    );
    drop(holder);
    receive
        .recv_timeout(Duration::from_secs(30))
        .expect("the waiter returned")
        .expect("the lock comes once its holder lets go");
    thread.join().expect("waiter thread");
}

fn wait_for_attempt(holder: &mut Conn, pid: u32, waiter: &std::thread::JoinHandle<()>) {
    let query = format!("SELECT query FROM pg_stat_activity WHERE pid = {pid}");
    wait_until(
        || {
            assert!(
                !waiter.is_finished(),
                "the waiter exited before taking the lock"
            );
            let rows = holder.query(&query).expect("read the waiter's query");
            rows.first()?[0].as_deref()?.contains(LOCK).then_some(())
        },
        || "the waiter did not attempt the real advisory lock".into(),
    );
}
