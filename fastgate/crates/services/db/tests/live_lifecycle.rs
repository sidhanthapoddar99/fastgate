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
        idle_stop: Duration::from_secs(1800),
    }
}

/// A scenario's own marks folder, and its database, whose hooks and cases find the folder.
fn scenario(root: &Path) -> (PathBuf, Database) {
    let marks = home().marks();
    let db = database(root, &marks);
    (marks, db)
}

#[test]
fn lifecycle_live() {
    if !common::in_fixture_queue("live_lifecycle::lifecycle_live") {
        return;
    }
    let root = tempfile::tempdir().expect("root");
    std::fs::create_dir(root.path().join("migrations")).expect("mkdir");
    std::fs::write(root.path().join("migrations/1.sql"), "one").expect("write");
    let root = root.path();
    a_copy_registers_each_name_before_it_exists(root);
    an_independent_case_can_use_its_share_of_connections(root);
    planned_names_do_not_authorize_cleanup(root);
    a_running_test_holds_no_broker_connection(root);
    a_failed_cleanup_is_kept_apart_and_retried_at_the_end(root);
    a_cleanup_that_keeps_failing_remains_available_to_gc(root);
    a_killed_wrapper_reads_as_could_not_run_and_its_copy_is_cleaned(root);
    a_filtered_hook_needs_the_case_name(root);
    a_handed_out_copy_keeps_its_case_for_its_drop(root);
    an_ended_run_makes_no_more_copies(root);
    closing_survives_an_unlink_failure_and_lost_reservation(root);
    a_confirmed_hook_is_not_run_again_when_drop_retries(root);
    a_target_ends_at_the_next_close_what_the_first_one_left(root);
}

/// A stop ends every process of the run, so it can fail the close that a target had just begun.
fn a_target_ends_at_the_next_close_what_the_first_one_left(root: &Path) {
    let (marks, db) = scenario(root);
    let lease = common::admit(&db_dir(), root);
    let until = std::time::Instant::now() + Duration::from_secs(60);
    let share = (&lease, common::maintain_borrower as _);
    let target = fastgate_db::Target::open(&db_dir(), &db, share, BTreeMap::new(), until, drop)
        .expect("a session in the run's own lease");
    let (copy, _) = target.copy("live_lifecycle::helper").expect("a copy");
    let dropped = marks.join(format!("{copy}.dropped"));
    std::fs::write(marks.join("fail-once"), "").expect("mark");
    assert_eq!(target.close().len(), 1, "the copy's hook failed");
    assert!(!dropped.exists());
    assert!(target.close().is_empty());
    assert!(dropped.exists(), "the second close ended the rest");
}

fn planned_names_do_not_authorize_cleanup(root: &Path) {
    use fastgate_db::{
        copy,
        lease::{By, Lease},
        lifecycle, wire,
    };
    let (_marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).unwrap();
    let rf = &session.file;
    let mut management = rf.management(0).unwrap();
    let plan = || copy::plan(&rf.run, rf.schemas.len()).unwrap();

    let planned = plan();
    let db_name = wire::ident(&planned.name);
    management
        .execute(&format!("CREATE DATABASE {db_name}"))
        .unwrap();
    let intent = Lease::new(
        &planned,
        0,
        Some("live_lifecycle::helper"),
        By::Handout,
        std::process::id(),
    );
    intent.write(&rf.cases_dir).unwrap();
    // Recovery sees the intent, as it would after a stopped process before the create reply.
    assert!(lifecycle::cleanup(rf, &intent).result.is_err());
    assert!(Conn::connect(&rf.target(0, &planned.name)).is_ok());
    management
        .execute(&format!("DROP DATABASE {db_name}"))
        .unwrap();
    lifecycle::cleanup(rf, &intent).result.unwrap();

    let planned = plan();
    let role = wire::ident(&planned.name);
    management.execute(&format!("CREATE ROLE {role}")).unwrap();
    let result = copies::create(
        &mut management,
        &|db| rf.target(0, db),
        &rf.template,
        &rf.schemas,
        &planned,
    );
    assert_eq!(result.unwrap(), copy::Created::Taken);
    let intent = Lease::new(
        &planned,
        0,
        Some("live_lifecycle::helper"),
        By::Handout,
        std::process::id(),
    );
    intent.write(&rf.cases_dir).unwrap();
    lifecycle::cleanup(rf, &intent).result.unwrap();
    common::collect(
        &db_dir(),
        fastgate_db::gc::Stop::IdleFor(Duration::from_secs(86_400)),
    )
    .unwrap();
    let rows = management
        .query(&format!(
            "SELECT FROM pg_roles WHERE rolname = {}",
            wire::literal(&planned.name)
        ))
        .unwrap();
    assert_eq!(rows.len(), 1);
    management.execute(&format!("DROP ROLE {role}")).unwrap();
    assert!(session.close().failures.is_empty());
}

fn a_running_test_holds_no_broker_connection(root: &Path) {
    let (marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).expect("opens");
    let wrapper = start_held_wrapper(&marks, &session.opened.run_file);
    let mut mgmt = Conn::connect(&session.file.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let rows = mgmt
        .query("SELECT count(*) FROM pg_stat_activity WHERE datname = 'fastgate' AND pid <> pg_backend_pid()")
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

fn a_failed_cleanup_is_kept_apart_and_retried_at_the_end(root: &Path) {
    let (marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).expect("opens");
    std::fs::write(marks.join("fail-once"), "").expect("fail once");
    let ended = common::wrap(&session.opened.run_file, &me().into(), &helper_args(HELPER))
        .expect("the case ran");
    assert_eq!(ended.status.code(), Some(0), "the test's result stands");
    assert_eq!(ended.record.status, "passed");
    assert!(ended.record.cleanup.is_some(), "{:?}", ended.record);
    assert_eq!(ended.warnings.len(), 1);
    let copy = ended.record.copy.clone();
    let lease = session.file.cases_dir.join(format!("{copy}.copy.json"));
    assert!(lease.is_file(), "the lease stays until the cleanup is done");
    assert!(Conn::connect(&session.file.target(0, &copy)).is_ok());
    let closed = session.close();
    assert!(closed.failures.is_empty(), "{:?}", closed.failures);
    assert_eq!(closed.cleaned, vec![copy.clone()]);
    assert!(marks.join(format!("{copy}.dropped")).is_file());
    assert!(!lease.exists());
}

fn a_cleanup_that_keeps_failing_remains_available_to_gc(root: &Path) {
    let (marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).expect("opens");
    std::fs::write(marks.join("fail-always"), "").expect("fail always");
    let ended = common::wrap(&session.opened.run_file, &me().into(), &helper_args(HELPER))
        .expect("the case ran");
    let rf = session.file.clone();
    let closed = session.close();
    assert_eq!(
        closed.failures.len(),
        1,
        "a cleanup that cannot finish is an error"
    );
    assert!(
        rf.cases_dir.with_extension("closing").is_file(),
        "the run file stays for gc to retry"
    );
    std::fs::remove_file(marks.join("fail-always")).expect("fixed");
    let closed = fastgate_db::finish_run(&rf, common::borrowers(&common::queue_store(&db_dir())));
    assert!(closed.failures.is_empty(), "{:?}", closed.failures);
    assert_eq!(closed.cleaned, vec![ended.record.copy]);
    assert!(!rf.cases_dir.with_extension("closing").exists());
}

fn a_confirmed_hook_is_not_run_again_when_drop_retries(root: &Path) {
    use fastgate_db::lease::Lease;

    let (marks, mut db) = scenario(root);
    db.server
        .settings
        .push("max_prepared_transactions=4".into());
    db.before_drop = Some(Hook {
        expand: Default::default(),
        command: vec![
            "sh".into(),
            "-c".into(),
            "echo cleaned >> \"$FG_MARKS/cleanup-count\"".into(),
        ],
        cases: vec![],
    });
    let session = common::open(&db_dir(), &db).unwrap();
    let handed = handout::copy(&session.opened.run_file, Some("live_lifecycle::helper")).unwrap();
    let lease = Lease::read(&Lease::path(&session.file.cases_dir, &handed.name)).unwrap();
    let target = lease
        .copy(&session.file)
        .target(session.file.ports[lease.shard], &handed.name);
    Conn::connect(&target)
        .unwrap()
        .execute("BEGIN; SELECT 1; PREPARE TRANSACTION 'fixture_pending_drop';")
        .unwrap();
    assert!(handout::drop(&session.opened.run_file, &handed.name).is_err());
    Conn::connect(&target)
        .unwrap()
        .execute("ROLLBACK PREPARED 'fixture_pending_drop'")
        .unwrap();
    handout::drop(&session.opened.run_file, &handed.name).unwrap();
    assert_eq!(
        std::fs::read_to_string(marks.join("cleanup-count")).unwrap(),
        "cleaned\n"
    );
    assert!(session.close().failures.is_empty());
}

fn closing_survives_an_unlink_failure_and_lost_reservation(root: &Path) {
    use fastgate_db::{lease::By, lifecycle, records};
    let (_marks, db) = scenario(root);
    let mut session = common::open(&db_dir(), &db).unwrap();
    let stale = session.file.clone();
    let active = stale.cases_dir.with_extension("json");
    let closing = stale.cases_dir.with_extension("closing");
    let saved = stale.cases_dir.with_extension("saved");
    handout::copy(&active, Some("live_lifecycle::helper")).unwrap();
    session.file.before_drop = Some(Hook {
        expand: Default::default(),
        command: vec![
            "sh".into(),
            "-c".into(),
            "mv -- \"$1\" \"$2\" && mkdir -- \"$1\"".into(),
            "sh".into(),
            closing.display().to_string(),
            saved.display().to_string(),
        ],
        cases: vec![],
    });
    let closed = session.close();
    assert_eq!(closed.failures.len(), 1);
    assert!(closed.failures[0].cause.contains("could not be removed"));
    let mut management = stale.management(0).unwrap();
    assert!(
        records::runs(&mut management)
            .unwrap()
            .iter()
            .all(|row| row.run != stale.run)
    );
    drop(management);
    std::fs::remove_dir(&closing).unwrap();
    std::fs::rename(&saved, &closing).unwrap();

    stale.write(&active).unwrap();
    assert!(
        lifecycle::open(
            &stale,
            Some("live_lifecycle::helper"),
            By::Handout,
            std::process::id()
        )
        .is_err()
    );
    std::fs::remove_file(&active).unwrap();
    let report = common::collect(
        &db_dir(),
        fastgate_db::gc::Stop::IdleFor(Duration::from_secs(86_400)),
    )
    .unwrap();
    assert!(report.errors.is_empty(), "{report:?}");
    assert!(report.forgotten_runs.contains(&stale.run));
    assert!(!closing.exists());

    let session = common::open(&db_dir(), &db).unwrap();
    let mut management = session.file.management(0).unwrap();
    records::forget_run(&mut management, &session.file.run).unwrap();
    drop(management);
    let error =
        handout::copy(&session.opened.run_file, Some("live_lifecycle::helper")).unwrap_err();
    assert!(error.cause.contains("no active registration"));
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
            let marks = PathBuf::from(std::env::var_os("FG_MARKS").unwrap());
            std::fs::write(marks.join("planned"), schemas).unwrap();
        }
        Ok("case") => case(),
        Ok("wrapper") => {
            let run_file = PathBuf::from(std::env::var("FG_RUN_FILE").expect("run file"));
            let ended =
                wrap::wrap_scoped(&run_file, &me().into(), &helper_args(HELPER)).expect("wrapped");
            std::process::exit(ended.status.code().unwrap_or(1));
        }
        _ => {}
    }
}

fn build() {
    let base = std::env::var("FASTGATE_DB_BASE_URL").expect("base url");
    let schema = std::env::var("FASTGATE_DB_SCHEMAS").expect("schema");
    let mut c = connect(&base);
    c.execute(&format!("CREATE TABLE {schema}.items (id int);"))
        .expect("built");
}

fn case() {
    let marks = PathBuf::from(std::env::var_os("FG_MARKS").expect("marks"));
    common::hold_case(&marks);
}

fn a_copy_registers_each_name_before_it_exists(root: &Path) {
    let (marks, mut db) = scenario(root);
    db.schemas.push("test_other".into());
    db.before_rename = Some(Hook {
        expand: Default::default(),
        command: common::helper_command(HELPER),
        cases: vec![],
    });
    let session = common::open(&db_dir(), &db).unwrap();
    let run = &session.opened.run_file;
    let copy = handout::copy(run, Some(HELPER)).unwrap();
    let planned = std::fs::read_to_string(marks.join("planned")).unwrap();
    assert_eq!(planned.split_whitespace().count(), 2);
    let mut conn = connect(&copy.urls[0]);
    for name in planned.split_whitespace() {
        conn.execute(&format!("SELECT * FROM {name}.items"))
            .unwrap();
    }
    drop(conn);
    handout::drop(run, &copy.name).unwrap();
    assert!(session.close().failures.is_empty());

    db.before_rename.as_mut().unwrap().command = vec!["false".into()];
    let session = common::open(&db_dir(), &db).unwrap();
    assert!(handout::copy(&session.opened.run_file, Some(HELPER)).is_err());
    assert!(session.close().failures.is_empty());
}

fn an_independent_case_can_use_its_share_of_connections(root: &Path) {
    let (_, db) = scenario(root);
    let lease = common::admit(&db_dir(), root);
    let until = std::time::Instant::now() + Duration::from_secs(60);
    let target = fastgate_db::Target::open(
        &db_dir(),
        &db,
        (&lease, common::maintain_borrower),
        BTreeMap::new(),
        until,
        drop,
    )
    .unwrap();
    let (name, bound) = target.copy(HELPER).unwrap();
    let clients: Vec<_> = (0..17)
        .map(|_| connect(&bound.set["DATABASE_URL"]))
        .collect();
    drop(clients);
    target.drop(&name).unwrap();
    assert!(target.close().is_empty());
}
