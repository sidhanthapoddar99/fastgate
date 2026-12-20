//! A shared server stops itself once no run has held it for its idle time, with nothing in the home
//! that started it: a temporary home deleted after a run, a run that ended without letting go, and
//! a home made again at the same path. A run that holds the server past that time keeps it, and a
//! run within it joins the warm server. Docker and the pinned image are required, and the test
//! fails without them.

use crate::common::{self, Home, IMAGE};
use fastgate_db::server::Spec;
use fastgate_db::wire::Conn;
use fastgate_db::{Database, ident};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// Short, so the test waits seconds; a project's is minutes.
const IDLE: Duration = Duration::from_secs(4);

/// How long a server may take past its idle time to be gone: the watcher's rounding and the
/// server's shutdown.
const MARGIN: Duration = Duration::from_secs(20);

fn database(root: &Path) -> Database {
    Database {
        project_id: "idle-fixture".into(),
        name: "idle".into(),
        project_root: root.to_owned(),
        server: Spec {
            image: IMAGE.into(),
            initdb_args: vec!["--no-data-checksums".into()],
            settings: vec!["work_mem=5MB".into()],
            shards: 1,
            max_connections: 50,
            memory: "512m".into(),
            tmpfs: "256m".into(),
        },
        schemas: vec!["test_idle".into()],
        inputs: vec!["migrations/*.sql".into()],
        build: vec!["sh".into(), "-c".into(), "true".into()],
        build_env: BTreeMap::new(),
        build_program: None,
        env: BTreeMap::new(),
        before_rename: None,
        after_copy: None,
        before_drop: None,
        connections_per_case: 4,
        idle_stop: IDLE,
    }
}

#[test]
fn idle_server_live() {
    if !common::in_fixture_queue("live_idle::idle_server_live") {
        return;
    }
    let home = Home::new("idle");
    let root = tempfile::tempdir().expect("project root");
    std::fs::create_dir(root.path().join("migrations")).expect("mkdir");
    std::fs::write(root.path().join("migrations/1.sql"), "one").expect("write");
    let db = database(root.path());
    let dir = home.db_dir();

    let held = a_run_holds_its_server_past_the_idle_time_and_the_next_joins_it(&dir, &db);
    let old = a_home_made_again_at_its_path_starts_beside_the_old_server(&dir, &db, &held);
    let crashed = a_run_that_never_let_go_leaves_its_server_to_stop(&dir, &db);
    std::fs::remove_dir_all(&dir).expect("the temporary home is deleted");
    for id in [&old, &crashed] {
        gone_within_its_idle_time(id);
    }
}

/// The container of the server a session holds.
fn container(session: &fastgate_db::Session) -> String {
    session.file.containers[0].clone()
}

fn a_run_holds_its_server_past_the_idle_time_and_the_next_joins_it(
    dir: &Path,
    db: &Database,
) -> String {
    let session = common::open(dir, db).expect("a session opens");
    let id = container(&session);
    std::thread::sleep(IDLE * 3);
    assert!(running(&id), "a held server outlives its idle time");
    let answered = Conn::connect(&session.file.target(0, ident::MANAGEMENT_DB));
    assert!(
        answered.is_ok(),
        "the held server answers: {:?}",
        answered.err()
    );
    assert!(session.close().failures.is_empty());
    let again = common::open(dir, db).expect("a session within the idle time opens");
    assert_eq!(
        container(&again),
        id,
        "a run within the idle time joins the warm server"
    );
    assert!(again.close().failures.is_empty());
    id
}

/// The home is deleted and made again at once, while its old server still runs: a new run starts
/// a server beside it, and the old one stops by itself.
fn a_home_made_again_at_its_path_starts_beside_the_old_server(
    dir: &Path,
    db: &Database,
    old: &str,
) -> String {
    std::fs::remove_dir_all(dir).expect("the home is deleted");
    std::fs::create_dir_all(dir).expect("and made again");
    assert!(
        running(old),
        "the old server has not reached its idle time yet"
    );
    let session = common::open(dir, db).expect("a session opens in the new home");
    assert_ne!(
        container(&session),
        old,
        "the new home has a server of its own"
    );
    assert!(session.close().failures.is_empty());
    old.to_owned()
}

/// A run whose process died: its connections end without a word, and the server stops once the
/// idle time has passed since that run joined.
fn a_run_that_never_let_go_leaves_its_server_to_stop(dir: &Path, db: &Database) -> String {
    let session = common::open(dir, db).expect("a session opens");
    let id = container(&session);
    let mut broker =
        Conn::connect(&session.file.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    broker
        .execute(
            "SELECT pg_terminate_backend(pid) FROM pg_stat_activity
             WHERE pid <> pg_backend_pid() AND backend_type = 'client backend'",
        )
        .expect("every other connection ends, as a killed run's do");
    drop(broker);
    // The process is gone, so nothing closes its session.
    std::mem::forget(session);
    id
}

fn gone_within_its_idle_time(id: &str) {
    let deadline = Instant::now() + IDLE + MARGIN;
    while exists(id) {
        assert!(
            Instant::now() < deadline,
            "container {id} still exists {} s after its idle time",
            MARGIN.as_secs()
        );
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// Whether Docker still has the container in any state, so it still counts against the memory
/// Docker may give servers.
fn exists(id: &str) -> bool {
    let out = Command::new("docker")
        .args(["ps", "--all", "--quiet", "--no-trunc", "--filter"])
        .arg(format!("id={id}"))
        .output()
        .expect("docker");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    !String::from_utf8_lossy(&out.stdout).trim().is_empty()
}

fn running(id: &str) -> bool {
    let out = Command::new("docker")
        .args(["inspect", "-f", "{{.State.Running}}", id])
        .output()
        .expect("docker");
    String::from_utf8_lossy(&out.stdout).trim() == "true"
}
