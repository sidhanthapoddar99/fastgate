//! Ownership checks and recovery after an interrupted drop.
use super::*;
use fastgate_db::{
    RunFile, copy,
    lease::{By, Lease},
    lifecycle, records, wire,
};

/// A stop ends every process of the run, so it can fail the close that a target had just begun.
pub(super) fn a_target_ends_at_the_next_close_what_the_first_one_left(root: &Path) {
    let (marks, db) = scenario(root);
    let lease = common::admit(&db_dir(), root);
    let until = std::time::Instant::now() + Duration::from_secs(60);
    let share = (&lease, common::maintain_borrower as _);
    let target = fastgate_db::Target::open(&db_dir(), &db, share, Default::default(), until, drop)
        .expect("a session in the run's own lease");
    let (copy, _) = target.copy("live_lifecycle::helper").expect("a copy");
    let dropped = marks.join(format!("{copy}.dropped"));
    std::fs::write(marks.join("fail-once"), "").expect("mark");
    assert_eq!(target.close().len(), 1, "the copy's hook failed");
    assert!(!dropped.exists());
    assert!(target.close().is_empty());
    assert!(dropped.exists(), "the second close ended the rest");
}

pub(super) fn planned_names_do_not_authorize_cleanup(root: &Path) {
    let (_marks, db) = scenario(root);
    let session = common::open(&db_dir(), &db).unwrap();
    let rf = &session.file;
    let mut management = rf.management(0).unwrap();
    check_foreign_database(rf, &mut management);
    check_foreign_role(rf, &mut management);
    assert!(session.close().failures.is_empty());
}

fn recorded_intent(rf: &RunFile, planned: &copy::Copy) -> Lease {
    let intent = Lease::new(planned, 0, Some(HELPER), By::Handout, std::process::id());
    intent.write(&rf.cases_dir).unwrap();
    intent
}

fn check_foreign_database(rf: &RunFile, management: &mut Conn) {
    let planned = copy::plan(&rf.run, rf.schemas.len()).unwrap();
    let db_name = wire::ident(&planned.name);
    management
        .execute(&format!("CREATE DATABASE {db_name}"))
        .unwrap();
    let intent = recorded_intent(rf, &planned);
    // Recovery sees the intent, as it would after a stopped process before the create reply.
    assert!(lifecycle::cleanup(rf, &intent).result.is_err());
    assert!(Conn::connect(&rf.target(0, &planned.name)).is_ok());
    management
        .execute(&format!("DROP DATABASE {db_name}"))
        .unwrap();
    lifecycle::cleanup(rf, &intent).result.unwrap();
}

fn check_foreign_role(rf: &RunFile, management: &mut Conn) {
    let planned = copy::plan(&rf.run, rf.schemas.len()).unwrap();
    let role = wire::ident(&planned.name);
    management.execute(&format!("CREATE ROLE {role}")).unwrap();
    let result = copies::create(
        management,
        &|db| rf.target(0, db),
        &rf.template,
        &rf.schemas,
        &planned,
    );
    assert_eq!(result.unwrap(), copy::Created::Taken);
    let intent = recorded_intent(rf, &planned);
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
}

pub(super) fn a_failed_cleanup_is_kept_apart_and_retried_at_the_end(root: &Path) {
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

pub(super) fn a_cleanup_that_keeps_failing_remains_available_to_gc(root: &Path) {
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

pub(super) fn a_confirmed_hook_is_not_run_again_when_drop_retries(root: &Path) {
    let (marks, mut db) = scenario(root);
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
    // A second database that the copy's role owns makes the drop refuse after its hook ran.
    let mut mgmt = session.file.management(lease.shard).unwrap();
    let other = format!(
        "CREATE DATABASE fixture_pending_drop OWNER \"{}\"",
        handed.name
    );
    mgmt.execute(&other).unwrap();
    assert!(handout::drop(&session.opened.run_file, &handed.name).is_err());
    mgmt.execute("DROP DATABASE fixture_pending_drop").unwrap();
    handout::drop(&session.opened.run_file, &handed.name).unwrap();
    assert_eq!(
        std::fs::read_to_string(marks.join("cleanup-count")).unwrap(),
        "cleaned\n"
    );
    assert!(session.close().failures.is_empty());
}

pub(super) fn closing_survives_an_unlink_failure_and_lost_reservation(root: &Path) {
    let (_marks, db) = scenario(root);
    let stale = fail_unlink(&db);
    let active = stale.cases_dir.with_extension("json");
    let closing = stale.cases_dir.with_extension("closing");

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

fn fail_unlink(db: &Database) -> RunFile {
    let mut session = common::open(&db_dir(), db).unwrap();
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

    stale
}

/// A collection after a crash reads only the run file, and its before-drop hook still starts from
/// what the run's launches started from, also what they inherited. The collection runs in a process
/// of its own whose inherited variable differs, and the hook sees the run's value, so it never acts
/// on the collector's resources. A secret the file never holds comes from the collector, and only
/// when the file's keyed hash proves it the run's: without it the hook, which would fall back to a
/// default resource, does not run, and the copy stays for a collection that has it.
pub(super) fn a_hook_after_a_crash_starts_from_the_run_it_belonged_to(root: &Path) {
    let (marks, mut db) = scenario(root);
    let script = "printf '%s|%s' \"${FIXTURE_RUN_MARK:-}\" \"${FG_DB_INTEGRATION_CASE:-}\" > \"$FG_MARKS/crash-hook-${FIXTURE_TOKEN:-default}\"";
    db.before_drop = Some(Hook {
        expand: Default::default(),
        command: vec!["sh".into(), "-c".into(), script.into()],
        cases: vec![],
    });
    let lease = common::admit(&db_dir(), root);
    let until = std::time::Instant::now() + Duration::from_secs(60);
    let share = (&lease, common::maintain_borrower as _);
    let launch = fastgate_base::env::LaunchEnv {
        set: BTreeMap::from([
            ("FIXTURE_RUN_MARK".into(), "the-run".into()),
            ("FIXTURE_TOKEN".into(), "fixture-sentinel-417".into()),
            (
                "APP_CONNECTION".into(),
                "host=h password=fixture-dsn-pw".into(),
            ),
        ]),
        ..Default::default()
    };
    let target = fastgate_db::Target::open(&db_dir(), &db, share, launch, until, drop)
        .expect("a session in the run's own lease");
    let (copy, bound) = target.copy(HELPER).expect("a copy");
    let run = &bound.set[fastgate_base::env::DB_RUN_ENV];
    let file = std::fs::read_dir(db_dir())
        .expect("servers")
        .map(|server| {
            server
                .expect("a server")
                .path()
                .join(format!("runs/{run}.json"))
        })
        .find(|path| path.exists())
        .expect("the run file");
    let kept = std::fs::read_to_string(&file).expect("the run file");
    for secret in ["fixture-sentinel-417", "fixture-dsn-pw"] {
        assert!(kept.contains("the-run") && !kept.contains(secret), "{kept}");
    }
    // What a collection after a crash reads: the run file alone, with no live session, in a
    // process of its own. A collection does this once the queue proved the run's tree retired.
    let rf = RunFile::read(&file).expect("the run file reads");
    let collect = |token: Option<&str>| {
        let mut collector = std::process::Command::new(me());
        collector
            .args(helper_args(HELPER))
            .env("FG_HELPER", "collect")
            .env("FG_RUN_FILE", &file)
            .env("FG_LEASE", Lease::path(&rf.cases_dir, &copy))
            .env("FG_DB_INTEGRATION_CASE", "the-collector")
            .env_remove("FIXTURE_TOKEN");
        if let Some(token) = token {
            collector.env("FIXTURE_TOKEN", token);
        }
        collector.output().expect("the collector")
    };
    for token in [None, Some("fixture-other-9")] {
        let refused = collect(token);
        let said = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "{token:?} ran the hook: {said}");
        assert!(
            said.contains("FIXTURE_TOKEN") && !said.contains("fixture-sentinel-417"),
            "{said}"
        );
        assert!(
            !marks.join("crash-hook-default").exists(),
            "the default was touched"
        );
        assert!(Lease::path(&rf.cases_dir, &copy).exists(), "the copy stays");
    }
    let collected = collect(Some("fixture-sentinel-417"));
    assert!(
        collected.status.success(),
        "{}",
        String::from_utf8_lossy(&collected.stderr)
    );
    let seen = std::fs::read_to_string(marks.join("crash-hook-fixture-sentinel-417"))
        .expect("the hook ran with the run's value");
    assert_eq!(seen, "the-run|live_lifecycle::lifecycle_live");
    assert!(target.close().is_empty());
}

/// The collection after a crash, in the process `FG_HELPER=collect` starts.
pub(super) fn collect() {
    let rf = RunFile::read(Path::new(&std::env::var_os("FG_RUN_FILE").unwrap())).unwrap();
    let lease = Lease::read(Path::new(&std::env::var_os("FG_LEASE").unwrap())).unwrap();
    let cleaned = lifecycle::cleanup(&rf, &lease);
    if let Err(e) = cleaned.result {
        eprintln!("{e:?}");
        std::process::exit(1);
    }
}
