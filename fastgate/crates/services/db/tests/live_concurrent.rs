//! Many at once against a real server: two runs that need one new template build it once, cases that
//! run at the same time each get a copy of their own, and a run whose session is killed while its
//! case runs stops its case at once so `gc` drops its copy and forgets the run. Docker and the
//! pinned image are required, and the test fails without them.
//!
//! The template build, each case, a session and a wrapper are this test binary run again, as the
//! ignored `helper` test, which does what `FG_HELPER` says. Each scenario has its own marks folder,
//! which the case finds through `FG_MARKS`, a variable of the database's cases.

use crate::common::{self, Home, connect, helper_args, me, wait_for};
use fastgate_db::control::Control;
use fastgate_db::gc::Stop;
use fastgate_db::server::Spec;
use fastgate_db::test_fixture::{Starter, wait_until};
use fastgate_db::{Capacity, Database, Session, SessionOptions, handout, ident, records, wrap};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

mod control;
mod isolation;
mod lost_shards;
mod workers;

const CASES_AT_ONCE: usize = 8;

const HELPER: &str = "live_concurrent::helper";

static HOME: std::sync::OnceLock<Home> = std::sync::OnceLock::new();

fn home() -> &'static Home {
    HOME.get_or_init(|| Home::new("concurrent"))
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
            // A pool of 56: five slots stay the superuser's, four for the broker, one for the
            // server's idle watcher.
            max_connections: 61,
            ..common::spec()
        },
        schemas: vec!["test_many".into()],
        inputs: vec!["migrations/*.sql".into()],
        build: common::helper_command(HELPER),
        build_env: BTreeMap::from([("FG_HELPER".into(), "build".into())]),
        build_program: None,
        env: BTreeMap::from([
            ("FG_HELPER".into(), "case".into()),
            ("TEST_SCHEMA".into(), "{schema}".into()),
            ("FG_MARKS".into(), marks.display().to_string()),
        ]),
        before_rename: None,
        after_copy: None,
        before_drop: None,
        connections_per_case: 16,
        idle_stop: Duration::from_secs(1800),
    }
}

#[test]
fn concurrent_live() {
    in_live_fixture("live_concurrent::concurrent_live", |root| {
        two_runs_at_once_build_the_template_once(root);
        cases_at_once_each_get_a_copy_of_their_own(root);
        isolation::sized_runs_reserve_capacity_until_cleanup(root);
        isolation::unsized_copies_reserve_capacity_before_opening_connections(root);
        isolation::createdb_is_exact_and_unmarked_extra_databases_are_kept(root);
        isolation::a_database_the_template_role_owned_survives_a_privileged_copy(root);
        control::control_connection_owns_its_handouts(root);
        a_run_prepares_one_copy_for_each_worker_slot(root);
        control::parked_worker_copy_yields_its_active_slot(root);
        control::fixture_worker_runs_both_hooks(root);
        control::a_partial_hook_cannot_block_control_close(root);
        isolation::ordinary_logins_end_with_their_copies(root);
        a_killed_session_stops_its_case_and_leaves_cleanup_to_gc(root);
    });
}

fn in_live_fixture(case: &str, run: impl FnOnce(&Path)) {
    if !common::in_fixture_queue(case) {
        return;
    }
    common::queue_store(&home().db_dir());
    let root = tempfile::tempdir().expect("root");
    std::fs::create_dir(root.path().join("migrations")).expect("mkdir");
    std::fs::write(root.path().join("migrations/1.sql"), "one").expect("write");
    run(root.path());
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
    let urls = Session::worker_slots(&session.file).expect("prepare the two slots");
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
        Session::worker_slots(&session.file).is_err(),
        "a group cannot allocate a second set"
    );
    let closed = session.close();
    assert_eq!(closed.cleaned.len(), 2);
    assert!(closed.failures.is_empty());
    assert!(left.query("SELECT 1").is_err());
    assert!(right.query("SELECT 1").is_err());
}

fn two_runs_at_once_build_the_template_once(root: &Path) {
    let marks = home().marks();
    let mut db = database(root, &marks);
    // Only this scenario needs a fresh template key and a build counter.
    db.build_env
        .insert("FG_MARKS_BUILD".into(), marks.display().to_string());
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
            std::thread::spawn(move || common::wrap(&run_file, &me().into(), &helper_args(HELPER)))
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

fn a_killed_session_stops_its_case_and_leaves_cleanup_to_gc(root: &Path) {
    let marks = home().marks();
    std::fs::write(marks.join("hold"), "").expect("hold");
    let mut command = std::process::Command::new(me());
    command
        .args(helper_args(HELPER))
        .env("FG_HELPER", "session")
        .env("FG_ROOT", root)
        .env("FG_MARKS", &marks)
        .env("FG_DB_DIR", home().db_dir());
    let mut session = Starter::spawn(&mut command, &marks);
    session.wait_for(&marks.join("running"), "the wrapped case to start");
    let run = std::fs::read_to_string(marks.join("run")).expect("the run");
    let case_pid: u32 = std::fs::read_to_string(marks.join("running"))
        .expect("case pid")
        .trim()
        .parse()
        .expect("numeric case pid");
    let case_id = fastgate_base::process::Identity::of(case_pid)
        .expect("read case identity")
        .expect("wrapped case is live");
    let case_waiter = fastgate_base::process::ExitWaiter::new(&case_id).expect("pin wrapped case");
    let day = Stop::IdleFor(Duration::from_secs(86_400));
    // While the foreground session and its wrapped case are live, GC keeps the copy and run.
    let report = common::collect(&home().db_dir(), day).expect("gc runs");
    assert!(
        report.dropped_copies.is_empty() && !report.forgotten_runs.contains(&run),
        "a run whose case still runs is kept: {report:?}"
    );
    // SIGKILLing the foreground session starter stops the wrapped case immediately without writing
    // `release`, leaving cleanup of the orphaned copy to GC.
    session.child.kill().expect("killed");
    session.child.wait().expect("reaped");
    assert!(
        case_waiter
            .wait(Instant::now() + Duration::from_secs(5))
            .expect("wait for wrapped case"),
        "wrapped case (pid {case_pid}) stayed alive after session starter SIGKILL"
    );
    let mut dropped = Vec::new();
    wait_until(
        || {
            let report = common::collect(&home().db_dir(), day).expect("gc runs");
            dropped.extend(report.dropped_copies);
            report.forgotten_runs.contains(&run).then_some(())
        },
        || format!("the orphaned database run {run} did not retire"),
    );
    assert_eq!(
        dropped.len(),
        1,
        "gc dropped the orphaned copy left by the killed wrapper: {dropped:?}"
    );
    let cases = std::fs::read_to_string(marks.join("cases")).expect("the cases folder");
    let failures = wrap::broker_failures(Path::new(cases.trim()));
    assert!(
        failures.len() == 1 && failures[0].1.contains("killed or crashed"),
        "the killed wrapper left an unfinished case record: {failures:?}"
    );
}

#[test]
#[ignore = "run by the live scenarios as a build command, a case, a session or a wrapper"]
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
            let reply = control::socket_action(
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
            let ended =
                wrap::wrap_scoped(&run_file, &me().into(), &helper_args(HELPER)).expect("wrapped");
            std::process::exit(ended.status.code().unwrap_or(1));
        }
        _ => {}
    }
}

/// Builds the template, waiting for the other caller when the fixture asks to hold it.
fn build() {
    let marks = std::env::var_os("FG_MARKS_BUILD").map(PathBuf::from);
    let mut c = connect(&var("FASTGATE_DB_BASE_URL"));
    let schema = var("FASTGATE_DB_SCHEMAS");
    if let Some(marks) = &marks
        && marks.join("hold-build").is_file()
    {
        std::fs::write(marks.join("building"), "").expect("signal template build");
        wait_for(&marks.join("release-build"));
    }
    // An extension only a superuser may create, as the project's own image allows.
    c.execute(&format!(
        "CREATE EXTENSION IF NOT EXISTS pageinspect SCHEMA public;
         CREATE TABLE {schema}.items (id int)"
    ))
    .expect("built");
    if let Some(marks) = marks {
        let mut builds = std::fs::read_to_string(marks.join("builds")).unwrap_or_default();
        builds.push_str("built\n");
        std::fs::write(marks.join("builds"), builds).expect("counted");
    }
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
    let argv: Vec<_> = std::iter::once(me().into())
        .chain(helper_args(HELPER))
        .collect();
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
        common::maintain_borrower,
    )
    .expect("opens");
    std::fs::write(marks.join("run"), &s.opened.run).expect("run");
    let cases = s.file.cases_dir.display().to_string();
    std::fs::write(marks.join("cases"), cases).expect("cases");
    let env = [
        (
            fastgate_base::env::DB_RUN_FILE_ENV,
            s.opened.run_file.display().to_string(),
        ),
        (fastgate_base::env::DB_RUN_ENV, s.opened.run.clone()),
    ];
    let file = s.opened.run_file.clone();
    let interrupt = fastgate_queue::launch::Interrupt::catch().expect("watch fixture interrupts");
    let finished = s
        .lease()
        .run_to_end(
            &argv,
            fastgate_queue::launch::StartWait::No,
            (fastgate_queue::launch::Role::Command, &interrupt),
            |cmd| {
                cmd.envs(env)
                    .env("FG_HELPER", "wrapper")
                    .env("FG_RUN_FILE", file);
            },
            |_| |_: &std::path::Path| {},
        )
        .expect("queue runs the case")
        .expect("not cancelled");
    let _ = s.close();
    let fastgate_queue::Ended::Exited(status) = finished.ended else {
        panic!("did not run");
    };
    std::process::exit(status.code().unwrap_or(1));
}
