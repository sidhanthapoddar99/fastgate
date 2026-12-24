//! A copy's lifecycle against a real server: no broker connection while a test runs, a cleanup that
//! fails kept apart from the test's result and retried, a wrapper killed while its test runs, a
//! filtered hook with no case name, and a handed-out copy dropped without its case repeated. Docker
//! and the pinned image are required, and the test fails without them.
//!
//! The template build, each case and a separate wrapper are this test binary run again, as the
//! ignored `helper` test. The case does what files in its marks folder say. Each scenario has its
//! own marks folder, which the hooks and the case find through `FG_MARKS`, a variable of the
//! database's cases.

use crate::common::{self, Home, connect, helper_args, me};
use fastgate_db::test_fixture::copies;
use fastgate_db::test_fixture::{Starter, wait_until};
use fastgate_db::wire::Conn;
use fastgate_db::{Database, Hook, handout, ident, wrap};
use fastgate_queue::machine::procs;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod broker;
mod cleanup;
mod full;
mod pool;
mod setup;

const HELPER: &str = "live_lifecycle::helper";

static HOME: std::sync::OnceLock<Home> = std::sync::OnceLock::new();

fn home() -> &'static Home {
    HOME.get_or_init(|| Home::new("lifecycle"))
}

fn db_dir() -> PathBuf {
    home().db_dir()
}

fn database(root: &Path, marks: &Path) -> Database {
    let hook = |script: String| Hook {
        expand: Default::default(),
        command: vec!["sh".into(), "-c".into(), script],
        cases: vec!["live_lifecycle::helper".into()],
    };
    Database {
        project_id: "lifecycle-fixture".into(),
        name: "life".into(),
        project_root: root.to_owned(),
        server: common::spec(),
        schemas: vec!["test_life".into()],
        inputs: vec!["migrations/*.sql".into()],
        build: common::helper_command(HELPER),
        build_env: BTreeMap::from([("FG_HELPER".into(), "build".into())]),
        build_program: None,
        env: BTreeMap::from([
            ("FG_HELPER".into(), "case".into()),
            ("FG_MARKS".into(), marks.display().to_string()),
        ]),
        before_rename: None,
        after_copy: Some(hook(
            "echo \"$FASTGATE_DB_WRAPPER_PID\" > \"$FG_MARKS/$FASTGATE_DB_NAME\"".into(),
        )),
        before_drop: Some(hook(
            "M=\"$FG_MARKS\"; if [ -e \"$M/fail-once\" ]; then rm \"$M/fail-once\"; exit 1; fi; \
             [ ! -e \"$M/fail-always\" ] || exit 1; \
             echo \"$FASTGATE_DB_CASE\" > \"$M/$FASTGATE_DB_NAME.dropped\""
                .into(),
        )),
        connections_per_case: 16,
        idle_stop: Duration::from_secs(1800),
    }
}

/// A scenario's own marks folder, and its database, whose hooks and cases find the folder.
fn scenario(root: &Path) -> (PathBuf, Database) {
    let marks = home().marks();
    let db = database(root, &marks);
    (marks, db)
}

/// A project with one migration.
fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("root");
    std::fs::create_dir(root.path().join("migrations")).expect("mkdir");
    std::fs::write(root.path().join("migrations/1.sql"), "one").expect("write");
    root
}

#[test]
fn setup_live() {
    if !common::in_fixture_queue("live_lifecycle::setup_live") {
        return;
    }
    let project = project();
    let root = project.path();
    setup::registered_targets_share_small_servers(root);
    setup::failed_setup_returns_every_copy(root);
    setup::a_copy_registers_each_name_before_it_exists(root);
    setup::a_case_gets_its_declared_connections_at_every_width(root);
    setup::a_short_server_runs_fewer_cases_at_once(root);
    setup::a_template_build_holds_one_cases_room(root);
    setup::a_target_waiting_for_room_lets_the_build_turn_go(root);
}

#[test]
fn room_live() {
    if !common::in_fixture_queue("live_lifecycle::room_live") {
        return;
    }
    let project = project();
    let root = project.path();
    broker::a_run_that_registers_beside_busy_cases_waits_its_turn(root);
    broker::a_close_past_the_deadline_waits_for_a_busy_place(root);
    broker::cases_that_hold_their_room_copy_at_once(root);
    broker::a_copy_that_uses_all_its_room_leaves_one_connection_for_its_drop(root);
    broker::a_room_is_returned_on_a_brokers_place(root);
    broker::a_standby_copy_that_fails_is_dropped_on_a_brokers_place(root);
}

#[test]
fn full_live() {
    if !common::in_fixture_queue("live_lifecycle::full_live") {
        return;
    }
    let project = project();
    let root = project.path();
    full::every_case_of_a_full_server_opens_its_last_connection(root);
    full::a_hold_on_the_server_takes_no_connection_of_a_case(root);
    full::a_run_of_the_whole_server_leaves_room_for_both_its_holds(root);
    full::a_run_beside_one_of_the_whole_server_is_refused_at_once(root);
    full::a_run_killed_as_its_rooms_go_back_takes_none_of_the_next_ones(root);
}

#[test]
fn pool_live() {
    if !common::in_fixture_queue("live_lifecycle::pool_live") {
        return;
    }
    let project = project();
    let root = project.path();
    pool::what_a_case_prepared_is_rolled_back_before_its_copy_goes(root);
    pool::a_ready_copy_on_either_shard_serves_the_next_case(root);
    pool::a_full_retirement_budget_drops_the_next_copy_at_once(root);
    pool::a_copy_without_its_marker_never_reaches_a_case(root);
    pool::a_refused_drop_leaves_the_pools_other_copy_to_go(root);
}

#[test]
fn lifecycle_live() {
    if !common::in_fixture_queue("live_lifecycle::lifecycle_live") {
        return;
    }
    let project = project();
    let root = project.path();
    cleanup::planned_names_do_not_authorize_cleanup(root);
    a_running_test_holds_no_broker_connection(root);
    cleanup::a_failed_cleanup_is_kept_apart_and_retried_at_the_end(root);
    cleanup::a_cleanup_that_keeps_failing_remains_available_to_gc(root);
    a_killed_wrapper_reads_as_could_not_run_and_its_copy_is_cleaned(root);
    a_filtered_hook_needs_the_case_name(root);
    a_handed_out_copy_keeps_its_case_for_its_drop(root);
    an_ended_run_makes_no_more_copies(root);
    cleanup::closing_survives_an_unlink_failure_and_lost_reservation(root);
    cleanup::a_confirmed_hook_is_not_run_again_when_drop_retries(root);
    cleanup::a_target_ends_at_the_next_close_what_the_first_one_left(root);
    cleanup::a_hook_after_a_crash_starts_from_the_run_it_belonged_to(root);
}

fn a_running_test_holds_no_broker_connection(root: &Path) {
    let (marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).expect("opens");
    let wrapper = start_held_wrapper(&marks, &session.opened.run_file);
    let mut mgmt = Conn::connect(&session.file.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let rows = mgmt
        .query("SELECT count(*) FROM pg_stat_activity WHERE datname = 'fastgate' AND usename = 'fastgate' AND pid <> pg_backend_pid()")
        .expect("counted");
    std::fs::write(marks.join("release"), "").expect("release");
    let ended = wrapper.finish();
    assert_eq!(
        ended.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ended.stderr)
    );
    assert_eq!(
        rows[0][0].as_deref(),
        Some("0"),
        "the wrapper's management connection is closed"
    );
    assert!(session.close().failures.is_empty());
}

fn a_killed_wrapper_reads_as_could_not_run_and_its_copy_is_cleaned(root: &Path) {
    let (marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).expect("opens");
    let mut wrapper = start_held_wrapper(&marks, &session.opened.run_file);
    let test_pid = std::fs::read_to_string(marks.join("running"))
        .expect("pid")
        .parse()
        .expect("numeric pid");
    let test = procs::pin(test_pid).expect("pin the held test");
    wrapper.child.kill().expect("killed");
    wrapper.child.wait().expect("reaped");
    std::fs::write(marks.join("release"), "").expect("release");
    wait_until(
        || {
            procs::exited_within(&test, Duration::ZERO)
                .unwrap()
                .then_some(())
        },
        || format!("the held test {test_pid} did not exit after release"),
    );
    let cases = session.file.cases_dir.clone();
    let failures = wrap::broker_failures(&cases);
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert!(failures[0].1.contains("killed or crashed"), "{failures:?}");
    let closed = session.close();
    assert!(closed.failures.is_empty(), "{:?}", closed.failures);
    assert_eq!(closed.cleaned.len(), 1, "the dead wrapper's copy");
    let dropped = marks.join(format!("{}.dropped", closed.cleaned[0]));
    assert_eq!(
        std::fs::read_to_string(dropped)
            .expect("before-drop ran")
            .trim(),
        "live_lifecycle::helper",
        "with the case from the lease"
    );
}

fn start_held_wrapper(marks: &Path, run_file: &Path) -> Starter {
    std::fs::write(marks.join("hold"), "").expect("hold");
    let mut command = std::process::Command::new(me());
    command
        .args(helper_args(HELPER))
        .env("FG_HELPER", "wrapper")
        .env("FG_RUN_FILE", run_file);
    let mut wrapper = Starter::spawn(&mut command, marks);
    wrapper.wait_for(&marks.join("running"), "the wrapped case to register");
    wrapper
}

fn a_filtered_hook_needs_the_case_name(root: &Path) {
    let (_marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).expect("opens");
    let unnamed = ["--list"].map(OsString::from).to_vec();
    let e = common::wrap(&session.opened.run_file, &me().into(), &unnamed)
        .expect_err("no case name, and the hooks filter by case");
    assert_eq!(e.code, "FG7009", "{}", e.message);
    let failures = wrap::broker_failures(&session.file.cases_dir);
    assert_eq!(failures.len(), 1, "recorded as broker-failed: {failures:?}");
    let closed = session.close();
    assert!(
        closed.failures.is_empty() && closed.cleaned.is_empty(),
        "no copy was made"
    );
}

fn a_handed_out_copy_keeps_its_case_for_its_drop(root: &Path) {
    let (marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).expect("opens");
    let run_file = &session.opened.run_file;
    let h = handout::copy(run_file, Some("live_lifecycle::helper")).expect("a copy");
    let owner = std::fs::read_to_string(marks.join(&h.name)).expect("after-copy ran");
    let parent = std::os::unix::process::parent_id();
    assert_eq!(
        owner.trim(),
        parent.to_string(),
        "the owner is db copy's caller"
    );
    assert!(h.env.contains_key("DATABASE_URL") && h.urls.len() == 1);
    handout::drop(run_file, &h.name).expect("dropped");
    let dropped = std::fs::read_to_string(marks.join(format!("{}.dropped", h.name)));
    assert_eq!(
        dropped.expect("before-drop ran").trim(),
        "live_lifecycle::helper"
    );
    assert!(session.close().failures.is_empty());
}

/// A caller that kept the run file in memory, such as a fixture that outlived its session, gets no
/// copy once the run has ended, because nobody would drop it.
fn an_ended_run_makes_no_more_copies(root: &Path) {
    let (_marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).expect("opens");
    let rf = session.file.clone();
    assert!(session.close().failures.is_empty());
    let late = fastgate_db::lifecycle::open(
        &rf,
        Some("live_lifecycle::helper"),
        fastgate_db::lease::By::Wrap,
        1,
    );
    let e = late.expect_err("an ended run makes no copy");
    assert_eq!(e.code.id, "FG7008", "{e}");
    let mut mgmt = Conn::connect(&rf.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let left = fastgate_db::records::databases(&mut mgmt).expect("databases");
    assert!(
        left.iter()
            .all(|d| ident::run_of_copy(&d.name) != Some(rf.run.as_str())),
        "{left:?}"
    );
}

#[test]
#[ignore = "run by lifecycle_live as a build command, a case or a wrapper"]
fn helper() {
    match std::env::var("FG_HELPER").as_deref() {
        Ok("build") => build(),
        Ok("build-pool") => build_pool(),
        Ok("case") if std::env::var("FASTGATE_DB_HOOK").as_deref() == Ok("before-rename") => {
            let mut db = connect(&std::env::var("FASTGATE_DB_BASE_URL").unwrap());
            let schemas = std::env::var("FASTGATE_DB_SCHEMAS").unwrap();
            for name in schemas.split_whitespace() {
                assert!(
                    db.query(&format!(
                        "SELECT 1 FROM pg_namespace WHERE nspname='{name}'"
                    ))
                    .unwrap()
                    .is_empty()
                );
            }
            let marks = marks();
            if marks.join("collide").exists() {
                db.execute(&format!("CREATE SCHEMA {schemas}")).unwrap();
            }
            std::fs::write(marks.join("planned"), schemas).unwrap();
        }
        Ok("case") if std::env::var("FASTGATE_DB_HOOK").as_deref() == Ok("before-drop") => {
            pool::change_the_held_row(&marks(), &std::env::var("DATABASE_URL").unwrap());
        }
        Ok("case") => case(),
        Ok("collect") => cleanup::collect(),
        Ok("drops") => fastgate_db::test_fixture::drop_copies_of(&PathBuf::from(
            std::env::var_os("FG_RUN_FILE").expect("run file"),
        )),
        Ok("wrapper") => {
            let run_file = PathBuf::from(std::env::var("FG_RUN_FILE").expect("run file"));
            let ended =
                wrap::wrap_scoped(&run_file, &me().into(), &helper_args(HELPER)).expect("wrapped");
            std::process::exit(ended.status.code().unwrap_or(1));
        }
        _ => {}
    }
}

/// A build that holds three connections, as a migration tool's pool does with the superuser's URL
/// it is given, until the test lets it go on.
fn build_pool() {
    let base = std::env::var("FASTGATE_DB_BASE_URL").expect("base url");
    let marks = marks();
    let pool: Vec<_> = (0..3).map(|_| common::connect_as_project(&base)).collect();
    std::fs::write(marks.join("building"), "").unwrap();
    wait_until(
        || marks.join("release").exists().then_some(()),
        || "the test did not let the build go on".into(),
    );
    drop(pool);
    build();
}

fn build() {
    let base = std::env::var("FASTGATE_DB_BASE_URL").expect("base url");
    let schema = std::env::var("FASTGATE_DB_SCHEMAS").expect("schema");
    let mut c = connect(&base);
    c.execute(&format!("CREATE TABLE {schema}.items (id int);"))
        .expect("built");
}

fn case() {
    let marks = marks();
    if marks.join("prepare").exists() {
        pool::leave_prepared(&std::env::var("DATABASE_URL").expect("a copy"));
    }
    common::hold_case(&marks);
}

fn marks() -> PathBuf {
    PathBuf::from(std::env::var_os("FG_MARKS").expect("marks"))
}
