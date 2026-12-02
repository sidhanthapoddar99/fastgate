//! Many at once against a real server: two runs that need one new template build it once, cases that
//! run at the same time each get a copy of their own, and a run whose session is killed while its
//! case runs is left to the case's wrapper and then to `gc`. Docker and the pinned image are
//! required, and the test fails without them.
//!
//! The template build, each case, a session and a wrapper are this test binary run again, as the
//! ignored `helper` test, which does what `FG_HELPER` says. Each scenario has its own marks folder,
//! which the case finds through `FG_MARKS`, a variable of the database's cases.

use crate::common;

use crate::common::{Home, connect, wait_for};
use fastgate_db::control::Control;
use fastgate_db::gc::Stop;
use fastgate_db::server::Spec;
use fastgate_db::test_fixture::{Starter, wait_until};
use fastgate_db::{Capacity, Database, Session, SessionOptions, handout, ident, records, wrap};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const IMAGE: &str = "postgres:19.0-alpine";
const CASES_AT_ONCE: usize = 8;

static HOME: std::sync::OnceLock<Home> = std::sync::OnceLock::new();

fn home() -> &'static Home {
    HOME.get_or_init(|| Home::new("concurrent"))
}

fn me() -> String {
    std::env::current_exe().expect("exe").display().to_string()
}

fn helper_args() -> Vec<OsString> {
    [
        "live_concurrent::helper",
        "--exact",
        "--ignored",
        "--nocapture",
    ]
    .map(OsString::from)
    .to_vec()
}

fn var(k: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| panic!("{k} is set"))
}

fn database(root: &Path, marks: &Path) -> Database {
    Database {
        project_id: "concurrent-fixture".into(),
        name: "many".into(),
        project_root: root.to_owned(),
        server: Spec {
            image: IMAGE.into(),
            initdb_args: vec!["--no-data-checksums".into()],
            settings: vec![],
            shards: 1,
            max_connections: 60,
            memory: "512m".into(),
            tmpfs: "256m".into(),
        },
        schemas: vec!["test_many".into()],
        inputs: vec!["migrations/*.sql".into()],
        build: std::iter::once(me())
            .chain(helper_args().iter().map(|a| a.to_string_lossy().into()))
            .collect(),
        build_env: BTreeMap::from([
            ("FG_HELPER".into(), "build".into()),
            ("FG_MARKS_BUILD".into(), marks.display().to_string()),
        ]),
        env: BTreeMap::from([
            ("FG_HELPER".into(), "case".into()),
            ("TEST_SCHEMA".into(), "{schema}".into()),
            ("FG_MARKS".into(), marks.display().to_string()),
        ]),
        after_copy: None,
        before_drop: None,
        idle_stop: Duration::from_secs(1800),
    }
}

#[test]
fn concurrent_live() {
    if !common::in_fixture_queue("live_concurrent::concurrent_live") {
        return;
    }
    common::queue_store(&home().db_dir())
        .activate_jobs()
        .expect("activate the private ledger before starting its concurrent clients");
    let root = tempfile::tempdir().expect("root");
    std::fs::create_dir(root.path().join("migrations")).expect("mkdir");
    std::fs::write(root.path().join("migrations/1.sql"), "one").expect("write");
    let root = root.path();
    two_runs_at_once_build_the_template_once(root);
    cases_at_once_each_get_a_copy_of_their_own(root);
    sized_runs_reserve_capacity_until_cleanup(root);
    unsized_copies_reserve_capacity_before_opening_connections(root);
    createdb_is_exact_and_unmarked_extra_databases_are_kept(root);
    control_connection_owns_its_handouts(root);
    a_run_prepares_one_copy_for_each_worker_slot(root);
    parked_worker_copy_yields_its_active_slot(root);
    fixture_worker_runs_both_hooks(root);
    a_partial_hook_cannot_block_control_close(root);
    ordinary_logins_end_with_their_copies(root);
    a_killed_session_leaves_its_run_to_the_wrapper_and_then_to_gc(root);
    a_lost_shard_waits_for_borrowers_then_recovers(root, true);
    a_lost_shard_waits_for_borrowers_then_recovers(root, false);
}

fn a_lost_shard_waits_for_borrowers_then_recovers(root: &Path, collect_first: bool) {
    use fastgate_db::server;
    let dir = home().db_dir();
    let db = database(root, &home().marks());
    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 2,
            connections_per_case: 4,
        }),
        createdb_cases: vec!["raw".into()],
        ..SessionOptions::default()
    };
    let session = common::open_with(&dir, &db, &options).unwrap();
    let run = session.file.clone();
    let active_file = session.opened.run_file.clone();
    let first = handout::copy(&active_file, Some("ordinary")).unwrap();
    let second = handout::copy(&active_file, Some("raw")).unwrap();
    let folder = dir.join(&session.opened.identity);
    let record = server::read_record(&folder).unwrap().unwrap();
    let lost = &record.shards[second.shard];
    assert!(
        std::process::Command::new("docker")
            .args(["rm", "--force", &lost.container_id])
            .output()
            .unwrap()
            .status
            .success()
    );

    let stop = Stop::IdleFor(Duration::from_secs(86_400));
    let report = common::collect(&dir, stop).unwrap();
    assert!(
        report
            .kept
            .iter()
            .any(|note| note.contains("a shard is missing"))
    );
    assert!(report.dropped_copies.is_empty());
    assert!(connect(&first.urls[0]).query("SELECT 1").is_ok());
    assert!(common::open_with(&dir, &db, &options).is_err());
    drop(session);
    if collect_first {
        let report = common::collect(&dir, stop).unwrap();
        assert!(report.errors.is_empty(), "{report:?}");
        assert!(report.forgotten_runs.contains(&run.run));
    }

    let recovered =
        common::open_with(&dir, &db, &options).expect("the retired shards were repaired");
    assert!(!active_file.exists());
    assert!(fastgate_db::lease::list(&run.cases_dir).unwrap().is_empty());
    let fresh = server::read_record(&folder).unwrap().unwrap();
    assert_eq!(fresh.shards.len(), 2);
    assert_ne!(
        fresh.shards[first.shard].container_id,
        record.shards[first.shard].container_id
    );
    assert!(handout::copy(&recovered.opened.run_file, Some("raw")).is_ok());
    assert!(recovered.close().failures.is_empty());
}

fn a_run_prepares_one_copy_for_each_worker_slot(root: &Path) {
    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 2,
            connections_per_case: 3,
        }),
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &database(root, &home().marks()), &options)
        .expect("two worker slots");
    let urls = session
        .prepare_worker_slots()
        .expect("prepare the two slots");
    let [left, right] = urls.as_slice() else {
        panic!("expected exactly two slots")
    };
    let mut left = connect(left);
    let mut right = connect(right);
    assert_ne!(
        left.query("SELECT current_database()").unwrap(),
        right.query("SELECT current_database()").unwrap(),
    );
    assert!(left.execute("CREATE DATABASE unprivileged_worker").is_err());
    assert!(
        session.prepare_worker_slots().is_err(),
        "a group cannot allocate a second set"
    );
    let closed = session.close();
    assert_eq!(closed.cleaned.len(), 2);
    assert!(closed.failures.is_empty());
    assert!(left.query("SELECT 1").is_err());
    assert!(right.query("SELECT 1").is_err());
}

fn control_connection_owns_its_handouts(root: &Path) {
    use std::os::unix::net::UnixStream;

    let db = database(root, &home().marks());
    let session = common::open(&home().db_dir(), &db).expect("session");
    let control = Control::start(&session.file).expect("control");
    let path = control.path().to_path_buf();
    let mut client = UnixStream::connect(&path).expect("client");
    let first = socket_action(
        &mut client,
        serde_json::json!({"operation":"copy","case":"one"}),
    );
    let name = first["copy"]["name"].as_str().expect("copy");
    let foreign = std::process::Command::new(me())
        .args(helper_args())
        .env("FG_HELPER", "control-foreign-drop")
        .env("FG_CONTROL_PATH", &path)
        .env("FG_CONTROL_COPY", name)
        .status()
        .expect("foreign client");
    assert!(foreign.success());
    let action = serde_json::json!({"operation":"drop","name":name});
    assert_eq!(socket_action(&mut client, action)["result"], "dropped");
    let second = socket_action(
        &mut client,
        serde_json::json!({"operation":"copy","case":"two"}),
    );
    let second_name = second["copy"]["name"].as_str().expect("copy");
    assert_ne!(second_name, name);
    disconnect(&mut client, &path);
    assert!(
        fastgate_db::lease::Lease::path(&session.file.cases_dir, second_name).is_file(),
        "an ended socket cannot authorize dropping a borrower's copy"
    );
    control
        .close()
        .expect("close with an idle persistent client");
    assert!(!path.exists());
    assert!(session.close().failures.is_empty());
}

fn disconnect(client: &mut std::os::unix::net::UnixStream, path: &Path) {
    use std::io::{ErrorKind, Read};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    client.shutdown(Shutdown::Write).unwrap();
    client
        .set_read_timeout(Some(Duration::from_millis(25)))
        .unwrap();
    wait_until(
        || {
            let _wake_accept = UnixStream::connect(path).unwrap();
            match client.read(&mut [0]) {
                Ok(0) => Some(()),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => None,
                other => panic!("unexpected control reply after closing: {other:?}"),
            }
        },
        || "control did not retire the closed peer".into(),
    );
}

fn parked_worker_copy_yields_its_active_slot(root: &Path) {
    use std::os::unix::net::UnixStream;

    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 1,
            connections_per_case: 5,
        }),
        createdb_cases: vec!["privileged".into(), "other-privileged".into()],
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &database(root, &home().marks()), &options)
        .expect("one active slot");
    let control = Control::start(&session.file).unwrap();
    let mut worker = UnixStream::connect(control.path()).unwrap();
    let mut foreign = UnixStream::connect(control.path()).unwrap();
    let copied = socket_worker_copy(&mut worker);
    assert_eq!(copied["result"], "copied");
    assert_eq!(
        socket_worker_copy(&mut worker)["copy"]["name"],
        copied["copy"]["name"]
    );
    let schema = park_worker_copy(&session, &mut worker, &mut foreign, &copied);
    resume_after_dedicated_case(&mut worker, &copied, &schema);

    let name = copied["copy"]["name"].as_str().unwrap();
    assert_eq!(socket_transition(&mut worker, "park", name), "parked");
    let privileged = socket_copy(&mut foreign, "other-privileged");
    let privileged = privileged["copy"]["name"].as_str().unwrap();
    assert_eq!(socket_transition(&mut foreign, "park", privileged), "error");
    assert_ne!(privileged, name);
    drop(worker);
    drop(foreign);
    control.close().unwrap();
    let cases = session.file.cases_dir.clone();
    assert!(session.close().failures.is_empty());
    assert!(fastgate_db::lease::list(&cases).unwrap().is_empty());
}

fn park_worker_copy(
    session: &Session,
    worker: &mut std::os::unix::net::UnixStream,
    foreign: &mut std::os::unix::net::UnixStream,
    copied: &serde_json::Value,
) -> String {
    let name = copied["copy"]["name"].as_str().unwrap();
    let url = copied["copy"]["urls"][0].as_str().unwrap();
    let mut conn = connect(url);
    assert!(
        conn.execute("CREATE DATABASE worker_cannot_create")
            .is_err()
    );
    let schema = fastgate_db::wire::ident(copied["copy"]["schemas"][0].as_str().unwrap());
    conn.execute(&format!(
        "CREATE TABLE {schema}.retained (id integer); INSERT INTO {schema}.retained VALUES (42)"
    ))
    .unwrap();
    assert_eq!(socket_transition(foreign, "park", name), "error");
    assert_eq!(socket_copy(worker, "privileged")["result"], "error");
    assert_eq!(socket_transition(worker, "park", name), "parked");
    assert_eq!(socket_worker_copy(worker)["result"], "error");
    assert!(conn.query("SELECT 1").is_err());
    let lease = fastgate_db::lease::Lease::read(&fastgate_db::lease::Lease::path(
        &session.file.cases_dir,
        name,
    ))
    .unwrap();
    assert!(
        fastgate_db::wire::Conn::connect(
            &lease
                .copy(&session.file)
                .target(session.file.ports[lease.shard], name)
        )
        .is_err()
    );
    schema
}

fn resume_after_dedicated_case(
    worker: &mut std::os::unix::net::UnixStream,
    copied: &serde_json::Value,
    schema: &str,
) {
    let name = copied["copy"]["name"].as_str().unwrap();
    let url = copied["copy"]["urls"][0].as_str().unwrap();
    let case = socket_copy(worker, "privileged");
    let dedicated = case["copy"]["name"].as_str().unwrap();
    assert_ne!(name, dedicated);
    assert_eq!(socket_transition(worker, "resume", name), "error");
    assert_eq!(socket_transition(worker, "drop", dedicated), "dropped");
    assert_eq!(socket_transition(worker, "resume", name), "resumed");
    assert_eq!(
        socket_worker_copy(worker)["copy"]["name"],
        copied["copy"]["name"]
    );
    assert_eq!(
        connect(url)
            .query(&format!("SELECT id FROM {schema}.retained"))
            .unwrap()[0][0]
            .as_deref(),
        Some("42")
    );
}

fn socket_worker_copy(worker: &mut std::os::unix::net::UnixStream) -> serde_json::Value {
    socket_action(worker, serde_json::json!({"operation":"worker-copy"}))
}

fn socket_copy(worker: &mut std::os::unix::net::UnixStream, case: &str) -> serde_json::Value {
    socket_action(worker, serde_json::json!({"operation":"copy","case":case}))
}

fn socket_transition(
    worker: &mut std::os::unix::net::UnixStream,
    operation: &str,
    name: &str,
) -> serde_json::Value {
    socket_action(
        worker,
        serde_json::json!({"operation":operation,"name":name}),
    )["result"]
        .clone()
}

fn socket_action(
    stream: &mut std::os::unix::net::UnixStream,
    request: serde_json::Value,
) -> serde_json::Value {
    use std::io::{BufRead, BufReader, Write};
    writeln!(stream, "{request}").expect("write request");
    let mut reply = String::new();
    BufReader::new(stream.try_clone().expect("reader"))
        .read_line(&mut reply)
        .expect("read reply");
    serde_json::from_str(&reply).expect("control reply")
}

fn fixture_worker_runs_both_hooks(root: &Path) {
    use fastgate_db::spec::Hook;
    let path = root.join("fixture.sock");
    let listener = std::os::unix::net::UnixListener::bind(&path).expect("hook socket");
    let worker = std::thread::spawn(move || {
        let (mut probe, _) = listener.accept().expect("authentication probe");
        assert!(std::io::read_to_string(&mut probe).unwrap().is_empty());
        for phase in ["after-copy", "before-drop", "after-copy"] {
            let (stream, _) = listener.accept().expect("hook connected");
            fixture_message(stream, phase);
        }
    });
    let mut db = database(root, &home().marks());
    db.after_copy = Some(Hook {
        command: vec!["false".into()],
        cases: vec![],
    });
    db.before_drop = Some(Hook {
        command: vec!["true".into()],
        cases: vec![],
    });
    let options = SessionOptions {
        hook_socket: Some((path, std::process::id())),
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &db, &options).expect("session");
    let run = &session.opened.run_file;
    let first = handout::copy(run, Some("suite::worker")).expect("first copy");
    handout::drop(run, &first.name).expect("worker cleanup");
    let log = std::fs::read_to_string(session.file.cases_dir.join(format!("{}.log", first.name)))
        .expect("timing log");
    assert!(log.contains("\"proof_us\":7"));
    let second = handout::copy(run, Some("suite::worker")).expect("second copy");
    worker.join().expect("fixture worker ends");
    handout::drop(run, &second.name).expect("fallback cleanup");
    assert!(session.close().failures.is_empty());
}

fn fixture_message(mut stream: std::os::unix::net::UnixStream, phase: &str) {
    use std::io::{BufRead, BufReader, Write};
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .expect("hook message");
    let request: serde_json::Value = serde_json::from_str(&line).expect("hook JSON");
    assert_eq!(request["phase"], phase);
    assert_eq!(request["case"], "suite::worker");
    assert_eq!(request["environment"]["PGDATABASE"], request["name"]);
    assert_eq!(request["schemas"].as_array().unwrap().len(), 1);
    assert_eq!(request["urls"].as_array().unwrap().len(), 1);
    writeln!(stream, "{{\"ok\":true,\"timings\":{{\"proof_us\":7}}}}").expect("hook reply");
}

fn a_partial_hook_cannot_block_control_close(root: &Path) {
    use fastgate_db::spec::Hook;
    use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    let path = root.join("partial-hook.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let (ready, partial) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let (mut probe, _) = listener.accept().unwrap();
        assert!(std::io::read_to_string(&mut probe).unwrap().is_empty());
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(12)))
            .unwrap();
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).unwrap();
        assert!(!line.is_empty());
        stream.write_all(b"{").unwrap();
        ready.send(()).unwrap();
        match stream.read(&mut [0]) {
            Ok(0) => {}
            // Closing with an unread partial reply can reset the peer.
            Err(error) if error.kind() == ErrorKind::ConnectionReset => {}
            other => panic!("the exchange was not cancelled: {other:?}"),
        }
    });
    let mut db = database(root, &home().marks());
    db.after_copy = Some(Hook {
        command: vec!["false".into()],
        cases: vec![],
    });
    let options = SessionOptions {
        hook_socket: Some((path, std::process::id())),
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &db, &options).unwrap();
    let control = fastgate_db::control::Control::start(&session.file).unwrap();
    let mut client = UnixStream::connect(control.path()).unwrap();
    writeln!(client, "{{\"operation\":\"copy\",\"case\":null}}").unwrap();
    wait_until(
        || match partial.try_recv() {
            Ok(()) => Some(()),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(e) => panic!("could not run the hook fixture: {e}"),
        },
        || "the hook fixture did not send its partial reply".into(),
    );
    let closing = Instant::now();
    control.close().unwrap();
    assert!(closing.elapsed() < Duration::from_secs(6));
    worker.join().unwrap();
    let run = session.file.clone();
    let leases = fastgate_db::lease::list(&run.cases_dir).unwrap();
    assert_eq!(leases.len(), 1);
    let closed = session.close();
    assert_eq!(closed.failures.len(), 1);
    assert!(closed.failures[0].cause.contains("did not acknowledge"));
    // The test owns the unscoped listener and has joined its only worker. Confirm that receipt
    // for this fixture so the disposable server can be collected.
    let mut lease: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&leases[0]).unwrap()).unwrap();
    lease["hook_in_flight"] = serde_json::json!(false);
    std::fs::write(&leases[0], serde_json::to_vec(&lease).unwrap()).unwrap();
    assert!(
        fastgate_db::finish_run(&run, &common::queue_store(&home().db_dir()))
            .failures
            .is_empty()
    );
}

fn createdb_is_exact_and_unmarked_extra_databases_are_kept(root: &Path) {
    let db = database(root, &home().marks());
    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 4,
            connections_per_case: 5,
        }),
        createdb_cases: vec!["suite::privileged".into(), "suite::other_privileged".into()],
        handout_timings: true,
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &db, &options).expect("session");
    let run_file = &session.opened.run_file;
    let regular = handout::copy(run_file, Some("suite::privileged_other")).expect("ordinary copy");
    let privileged = handout::copy(run_file, Some("suite::privileged")).expect("privileged copy");
    let other =
        handout::copy(run_file, Some("suite::other_privileged")).expect("second privileged copy");
    assert_eq!(regular.env["PGUSER"], regular.name);
    let mut ordinary = connect(&regular.urls[0]);
    ordinary
        .execute("SET deadlock_timeout = '100ms'; SET track_functions = 'all'")
        .expect("ordinary case can set the session parameters Studio checks");
    assert!(ordinary.execute("CREATE DATABASE forbidden_extra").is_err());
    let mut raw = connect(&privileged.urls[0]);
    raw.execute("CREATE DATABASE owned_extra")
        .expect("allowed case");
    assert!(
        raw.execute("CREATE DATABASE foreign_owner OWNER fastgate_owner")
            .is_err()
    );
    assert!(
        raw.execute(&format!(
            "CREATE DATABASE forbidden_clone TEMPLATE {}",
            fastgate_db::wire::ident(&session.opened.template)
        ))
        .is_err()
    );
    assert_isolated(&session, &db, &[&regular, &other], &privileged);
    assert!(handout::copy(run_file, Some("suite::privileged")).is_err());
    let refused = handout::drop(run_file, &privileged.name).unwrap_err();
    assert!(
        refused.cause.contains("still owns other databases"),
        "{refused}"
    );
    assert!(
        raw.query("SELECT 1").is_ok(),
        "the refused cleanup keeps the marked copy too"
    );
    let mut mgmt = session
        .file
        .management(privileged.shard)
        .expect("management");
    assert!(
        !mgmt
            .query("SELECT oid FROM pg_database WHERE datname = 'owned_extra'")
            .expect("query")
            .is_empty()
    );
    mgmt.execute("DROP DATABASE owned_extra")
        .expect("clean up the fixture database");
    handout::drop(run_file, &privileged.name).expect("retire the case after its own cleanup");
    handout_phases(&session.file.cases_dir, &privileged.name);
    let rows = mgmt
        .query("SELECT datname FROM pg_database WHERE datname = 'owned_extra'")
        .expect("database list");
    assert!(rows.is_empty(), "the extra database was dropped");
    assert!(
        ordinary.query("SELECT 1").is_ok(),
        "the other case remains usable"
    );
    drop(mgmt);
    drop(ordinary);
    let closed = session.close();
    assert!(closed.failures.is_empty(), "{:?}", closed.failures);
}

fn assert_isolated(
    session: &Session,
    db: &Database,
    local: &[&handout::Handed],
    raw: &handout::Handed,
) {
    use fastgate_db::{copy::Copy, wire::Conn};
    let other = common::open(&home().db_dir(), db).unwrap();
    let borrowed = handout::copy(&other.opened.run_file, Some("ordinary")).unwrap();
    assert!(local.iter().all(|copy| copy.shard != raw.shard));
    for copy in local.iter().copied().chain([&borrowed]) {
        let login = Copy {
            name: copy.name.clone(),
            schemas: copy.schemas.clone(),
            password: copy.password.clone(),
        };
        assert!(
            Conn::connect(&login.target(session.file.ports[raw.shard], "owned_extra")).is_err()
        );
    }
    assert!(other.close().failures.is_empty());
}

fn ordinary_logins_end_with_their_copies(root: &Path) {
    use fastgate_db::spec::Hook;
    let mut db = database(root, &home().marks());
    db.after_copy = Some(Hook {
        command: [
            "sh",
            "-c",
            "printf 'copy: %s\n' \"$PGPASSWORD\"; printf 'url: %s\n' \"$DATABASE_URL\" >&2",
        ]
        .map(String::from)
        .to_vec(),
        cases: vec![],
    });
    let session = common::open(&home().db_dir(), &db).unwrap();
    let run = &session.file;
    let take = || handout::copy(&session.opened.run_file, Some("ordinary")).unwrap();
    let first = take();
    assert_private_copy_state(&session, &first);
    let other = take();
    let first_lease = fastgate_db::lease::Lease::read(&fastgate_db::lease::Lease::path(
        &run.cases_dir,
        &first.name,
    ))
    .unwrap();
    assert_eq!(first.env["PGUSER"], first.name);
    assert_eq!(other.env["PGUSER"], other.name);
    assert!(
        fastgate_db::wire::Conn::connect(&first_lease.copy(run).target(run.ports[0], &other.name))
            .is_err()
    );

    handout::drop(&session.opened.run_file, &first.name).unwrap();
    let next = take();
    assert_eq!(next.env["PGUSER"], next.name);
    assert_ne!(first.env["PGUSER"], next.env["PGUSER"]);
    let mut mgmt = run.management(0).unwrap();
    let query = format!(
        "SELECT rolname FROM pg_roles WHERE rolname = '{}'",
        first.name
    );
    assert!(mgmt.query(&query).unwrap().is_empty());
    assert!(session.close().failures.is_empty());
}

fn assert_private_copy_state(session: &Session, copy: &handout::Handed) {
    let directory = &session.file.cases_dir;
    let run = std::fs::read(&session.opened.run_file).unwrap();
    let lease = std::fs::read(fastgate_db::lease::Lease::path(directory, &copy.name)).unwrap();
    for bytes in [run, lease] {
        let record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert!(record.get("password").is_none());
    }
    let log = std::fs::read_to_string(directory.join(format!("{}.log", copy.name))).unwrap();
    assert!(log.contains("copy: ********"));
    assert!(log.contains("url: postgresql://"));
    assert!(!log.contains(&copy.password));
    assert!(connect(&copy.urls[0]).query("SELECT 1").is_ok());
}

fn handout_phases(cases: &Path, name: &str) {
    let read = |phase| {
        let path = cases
            .join("handout-timings")
            .join(format!("{name}.{phase}.json"));
        let content = std::fs::read(path).expect("phase record");
        serde_json::from_slice::<serde_json::Value>(&content).expect("phase JSON")
    };
    let setup = read("copy");
    assert_eq!(setup["case"], "suite::privileged");
    for phase in [
        "management_connect_us",
        "create_us",
        "prepare_schemas_us",
        "role_acl_us",
    ] {
        assert!(
            setup["copy_timings"][phase].as_u64().unwrap() > 0,
            "{phase}"
        );
    }
    let cleanup = read("drop");
    for phase in ["management_connect_us", "drop_database_us", "drop_role_us"] {
        assert!(
            cleanup["drop_timings"][phase].as_u64().unwrap() > 0,
            "{phase}"
        );
    }
}

fn sized_runs_reserve_capacity_until_cleanup(root: &Path) {
    let db = database(root, &home().marks());
    let db_dir = home().db_dir();
    let width = |test_threads, connections_per_case| SessionOptions {
        capacity: Some(Capacity {
            test_threads,
            connections_per_case,
        }),
        ..SessionOptions::default()
    };
    let a = common::open_with(&db_dir, &db, &width(2, 23)).expect("48 connections with headroom");
    let b = common::open_with(&db_dir, &db, &width(1, 7)).expect("8 more connections");
    let queue = common::queue_store(&db_dir);
    let slot = fastgate_queue::connection_pool(&a.opened.identity);
    let granted = |run: &fastgate_queue::RunId| {
        queue
            .scan()
            .expect("queue")
            .leases
            .into_iter()
            .find(|entry| entry.lease.run() == run)
            .expect("the session holds a queue lease")
            .lease
            .ticket
            .ask
            .slots[&slot]
    };
    for (run, count) in [(&a.file.queue_run, 48), (&b.file.queue_run, 8)] {
        let granted = granted(run);
        assert_eq!(
            (granted.count, granted.capacity, granted.per_thread),
            (count, 56, false)
        );
    }
    let full = common::open_with(&db_dir, &db, &width(1, 7)).expect_err("64 exceeds the server");
    assert_eq!(full.code.id, fastgate_diag::codes::queue::WOULD_WAIT.id);
    assert!(full.cause.contains(&slot));
    assert_eq!(
        records::runs(&mut a.file.management(0).expect("server"))
            .expect("run rows")
            .len(),
        2
    );
    assert!(b.close().failures.is_empty());
    let c = common::open_with(&db_dir, &db, &width(1, 7)).expect("reservation released");
    let path = &c.opened.run_file;
    let case = handout::copy(path, Some("first")).expect("one copy");
    let mut connection = connect(&case.urls[0]);
    let rows = connection
        .query("SELECT datconnlimit, rolconnlimit FROM pg_database, pg_roles WHERE datname = current_database() AND rolname = current_user")
        .expect("connection limit");
    assert_eq!(rows[0][0].as_deref(), Some("7"));
    assert_eq!(rows[0][1].as_deref(), Some("7"));
    let full = handout::copy(path, Some("second")).expect_err("width is one");
    assert!(full.cause.contains("all 1 case copies in use"));
    drop(connection);
    handout::drop(path, &case.name).expect("returns one place");
    assert!(handout::copy(path, Some("third")).is_ok());
    assert!(c.close().failures.is_empty());
    assert!(a.close().failures.is_empty());
}

fn unsized_copies_reserve_capacity_before_opening_connections(root: &Path) {
    let mut db = database(root, &home().marks());
    db.server.max_connections = 12;
    let session = common::open(&home().db_dir(), &db).unwrap();
    let run = &session.opened.run_file;
    let gate = std::sync::Barrier::new(2);
    let attempt = || {
        gate.wait();
        handout::copy(run, Some("ordinary"))
    };
    let (left, right) = std::thread::scope(|threads| {
        let left = threads.spawn(attempt);
        let right = attempt();
        (left.join().unwrap(), right)
    });
    let (copy, refused) = match (left, right) {
        (Ok(copy), Err(refused)) | (Err(refused), Ok(copy)) => (copy, refused),
        _ => panic!("one case reserves the small pool and only one is admitted"),
    };
    assert_eq!(refused.code.id, fastgate_diag::codes::db::SERVER_FULL.id);
    let rows = connect(&copy.urls[0])
        .query("SELECT rolconnlimit FROM pg_roles WHERE rolname = current_user")
        .unwrap();
    assert_eq!(rows[0][0].as_deref(), Some("4"));
    handout::drop(run, &copy.name).unwrap();
    assert!(handout::copy(run, Some("next")).is_ok());
    assert!(session.close().failures.is_empty());
}

fn two_runs_at_once_build_the_template_once(root: &Path) {
    let marks = home().marks();
    let db = database(root, &marks);
    std::fs::write(marks.join("hold-build"), "").expect("hold the template build");
    let open = || {
        let db = db.clone();
        std::thread::spawn(move || {
            let options = SessionOptions {
                capacity: Some(Capacity {
                    test_threads: 1,
                    connections_per_case: 2,
                }),
                ..SessionOptions::default()
            };
            common::open_with(&home().db_dir(), &db, &options).expect("opens")
        })
    };
    let a = open();
    wait_until(
        || {
            assert!(
                !a.is_finished(),
                "the first template caller exited during setup"
            );
            marks.join("building").is_file().then_some(())
        },
        || "the first caller did not reach the template build".into(),
    );
    let b = open();
    let store = common::queue_store(&home().db_dir());
    wait_until(
        || {
            assert!(
                !b.is_finished(),
                "the second template caller exited during setup"
            );
            (store.scan().expect("scan the fixture queue").leases.len() == 2).then_some(())
        },
        || "the second caller did not reserve its database run".into(),
    );
    std::fs::write(marks.join("release-build"), "").expect("release the template build");
    let (a, b) = (a.join(), b.join());
    let (a, b) = (a.expect("first borrower"), b.expect("second borrower"));
    assert_eq!(a.opened.template, b.opened.template);
    let built = [&a, &b]
        .iter()
        .filter(|s| s.opened.built_ms[0].is_some())
        .count();
    assert_eq!(built, 1, "one run built, the other waited and reused it");
    let builds = std::fs::read_to_string(marks.join("builds")).expect("the build ran");
    assert_eq!(builds.lines().count(), 1, "the build command ran once");
    assert!(a.close().failures.is_empty() && b.close().failures.is_empty());
}

fn cases_at_once_each_get_a_copy_of_their_own(root: &Path) {
    let marks = home().marks();
    let db = database(root, &marks);
    let session = common::open(&home().db_dir(), &db).expect("opens");
    let cases: Vec<_> = (0..CASES_AT_ONCE)
        .map(|_| {
            let run_file = session.opened.run_file.clone();
            std::thread::spawn(move || wrap::wrap(&run_file, &me().into(), &helper_args()))
        })
        .collect();
    let mut copies = Vec::new();
    for case in cases {
        let ended = case.join().expect("joined").expect("the case ran");
        assert_eq!(ended.status.code(), Some(0), "{:?}", ended.record);
        copies.push(ended.record.copy);
    }
    copies.sort();
    copies.dedup();
    assert_eq!(copies.len(), CASES_AT_ONCE, "every case had its own copy");
    let mut mgmt = fastgate_db::wire::Conn::connect(&session.file.target(0, ident::MANAGEMENT_DB))
        .expect("management connection");
    let left = records::databases(&mut mgmt).expect("databases");
    assert!(
        left.iter().all(|d| ident::run_of_copy(&d.name).is_none()),
        "every copy was dropped: {left:?}"
    );
    assert!(session.close().failures.is_empty());
}

fn a_killed_session_leaves_its_run_to_the_wrapper_and_then_to_gc(root: &Path) {
    let marks = home().marks();
    std::fs::write(marks.join("hold"), "").expect("hold");
    let mut command = std::process::Command::new(me());
    command
        .args(helper_args())
        .env("FG_HELPER", "session")
        .env("FG_ROOT", root)
        .env("FG_MARKS", &marks)
        .env("FG_DB_DIR", home().db_dir());
    let mut session = Starter::spawn(&mut command, &marks);
    session.wait_for(&marks.join("running"), "the wrapped case to start");
    session.child.kill().expect("killed");
    session.child.wait().expect("reaped");
    let run = std::fs::read_to_string(marks.join("run")).expect("the run");
    let day = Stop::IdleFor(Duration::from_secs(86_400));
    let report = common::collect(&home().db_dir(), day).expect("gc runs");
    assert!(
        report.dropped_copies.is_empty() && !report.forgotten_runs.contains(&run),
        "a run whose case still runs is kept: {report:?}"
    );
    std::fs::write(marks.join("release"), "").expect("release");
    let mut dropped = Vec::new();
    wait_until(
        || {
            let report = common::collect(&home().db_dir(), day).expect("gc runs");
            dropped.extend(report.dropped_copies);
            report.forgotten_runs.contains(&run).then_some(())
        },
        || format!("the orphaned database run {run} did not retire"),
    );
    assert!(
        dropped.is_empty(),
        "the wrapper dropped its own copy: {dropped:?}"
    );
    let cases = std::fs::read_to_string(marks.join("cases")).expect("the cases folder");
    let failures = wrap::broker_failures(Path::new(cases.trim()));
    assert!(
        failures.is_empty(),
        "the case ended with its result: {failures:?}"
    );
}

#[test]
#[ignore = "run by concurrent_live as a build command, a case, a session or a wrapper"]
fn helper() {
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|arg| arg == "fg-db-launch") {
        std::process::exit(fastgate_queue::launch::launcher(&args[at + 1..]));
    }
    match std::env::var("FG_HELPER").as_deref() {
        Ok("build") => build(),
        Ok("case") => case(),
        Ok("session") => session(),
        Ok("control-foreign-drop") => {
            let mut client =
                std::os::unix::net::UnixStream::connect(var("FG_CONTROL_PATH")).expect("connect");
            let reply = socket_action(
                &mut client,
                serde_json::json!({
                    "operation": "drop",
                    "name": var("FG_CONTROL_COPY"),
                }),
            );
            assert_eq!(reply["result"], "error");
            assert!(
                reply["cause"]
                    .as_str()
                    .unwrap()
                    .contains("not leased to this client")
            );
        }
        Ok("wrapper") => {
            let run_file = PathBuf::from(var("FG_RUN_FILE"));
            let ended = wrap::wrap(&run_file, &me().into(), &helper_args()).expect("wrapped");
            std::process::exit(ended.status.code().unwrap_or(1));
        }
        _ => {}
    }
}

/// Builds the template, waiting for the other caller when the fixture asks to hold it.
fn build() {
    let marks = PathBuf::from(var("FG_MARKS_BUILD"));
    let mut c = connect(&var("FASTGATE_DB_BASE_URL"));
    let schema = var("FASTGATE_DB_SCHEMAS");
    if marks.join("hold-build").is_file() {
        std::fs::write(marks.join("building"), "").expect("signal template build");
        wait_for(&marks.join("release-build"));
    }
    c.execute(&format!("CREATE TABLE {schema}.items (id int)"))
        .expect("built");
    let mut builds = std::fs::read_to_string(marks.join("builds")).unwrap_or_default();
    builds.push_str("built\n");
    std::fs::write(marks.join("builds"), builds).expect("counted");
}

/// Writes a row and finds it alone, so no other case shares its copy. With `hold` in the marks
/// folder, it says it runs and waits for `release`.
fn case() {
    let marks = PathBuf::from(var("FG_MARKS"));
    common::hold_case(&marks);
    let schema = var("TEST_SCHEMA");
    let mut c = connect(&var("DATABASE_URL"));
    let rows = c
        .query(&format!(
            "INSERT INTO {schema}.items VALUES (1); SELECT count(*) FROM {schema}.items"
        ))
        .expect("the case writes");
    assert_eq!(
        rows[0][0].as_deref(),
        Some("1"),
        "the copy is the case's own"
    );
}

/// A session in a process of its own: it opens the run, says where, and runs one wrapped case.
fn session() {
    let marks = PathBuf::from(var("FG_MARKS"));
    let db = database(Path::new(&var("FG_ROOT")), &marks);
    let db_dir = PathBuf::from(var("FG_DB_DIR"));
    let mut queue = common::queue(&db_dir);
    let argv: Vec<_> = std::iter::once(me().into()).chain(helper_args()).collect();
    queue.launcher = Some(
        argv.iter()
            .cloned()
            .chain(["--".into(), "fg-db-launch".into()])
            .collect(),
    );
    let mut s = Session::open_with(
        &db_dir,
        &db,
        &SessionOptions::default(),
        &queue,
        common::request(&db.project_root),
    )
    .expect("opens");
    std::fs::write(marks.join("run"), &s.opened.run).expect("run");
    let cases = s.file.cases_dir.display().to_string();
    std::fs::write(marks.join("cases"), cases).expect("cases");
    let env = s.env();
    let file = s.opened.run_file.clone();
    let interrupt = fastgate_queue::launch::Interrupt::catch().expect("watch fixture interrupts");
    let fastgate_queue::Launch::Started(started) = s
        .lease()
        .launch_observed(
            &argv,
            fastgate_queue::launch::StartWait::No,
            &interrupt,
            |cmd| {
                cmd.envs(env)
                    .env("FG_HELPER", "wrapper")
                    .env("FG_RUN_FILE", file);
            },
        )
        .expect("queue starts the case")
    else {
        panic!("not started");
    };
    let finished = started.wait_observed(&interrupt, |_| {}).expect("ran");
    let _ = s.close();
    let fastgate_queue::Ended::Exited(status) = finished.ended else {
        panic!("did not run");
    };
    std::process::exit(status.code().unwrap_or(1));
}
