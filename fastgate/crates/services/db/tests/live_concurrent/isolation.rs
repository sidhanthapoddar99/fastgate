use super::*;
use fastgate_db::wire::Conn;

pub(super) fn createdb_is_exact_and_unmarked_extra_databases_are_kept(root: &Path) {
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
        .expect("ordinary case can set the session parameters a project checks");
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
    use fastgate_db::copy::Copy;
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

pub(super) fn ordinary_logins_end_with_their_copies(root: &Path) {
    use fastgate_db::spec::Hook;
    let mut db = database(root, &home().marks());
    db.after_copy = Some(Hook {
        expand: Default::default(),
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
    // A hook's log hides `DATABASE_URL` whole, as the run's own log does.
    assert!(log.contains("url: ********"), "{log}");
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

pub(super) fn sized_runs_reserve_capacity_until_cleanup(root: &Path) {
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
    let peer_db = database(root, &home().marks());
    let b = common::open_with(&db_dir, &peer_db, &width(1, 7)).expect("8 more connections");
    assert_eq!(a.opened.template, b.opened.template);
    assert!(
        b.opened.built_ms.iter().all(Option::is_none),
        "a new case marks directory leaves the sealed template reusable"
    );
    let queue = common::queue_store(&db_dir);
    let slot = fastgate_schedule::connection_pool(&a.opened.identity);
    let granted = |run: &fastgate_base::RunId| {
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
    for (run, count) in [(&a.file.queue_run, 50), (&b.file.queue_run, 10)] {
        let granted = granted(run);
        assert_eq!(
            (granted.count, granted.capacity, granted.per_thread),
            (count, 61, false),
            "its rooms, and the holds of its starter and its command"
        );
    }
    let full = common::open_with(&db_dir, &db, &width(1, 7)).expect_err("70 exceeds the server");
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

pub(super) fn unsized_copies_reserve_capacity_before_opening_connections(root: &Path) {
    let mut db = database(root, &home().marks());
    db.server.max_connections = 13;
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

/// On a server others share, a database that already belonged to the template's role is never
/// dropped with a privileged copy, even though making the copy hands it to the copy's role: the
/// copy's cleanup refuses, and the database keeps its identity and its data.
pub(super) fn a_database_the_template_role_owned_survives_a_privileged_copy(root: &Path) {
    let db = database(root, &home().marks());
    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 2,
            connections_per_case: 5,
        }),
        createdb_cases: vec!["suite::privileged".into()],
        ..SessionOptions::default()
    };
    let session = common::open_with(&home().db_dir(), &db, &options).expect("session");
    let run_file = &session.opened.run_file;
    let shards = 0..session.file.ports.len();
    let mut before = Vec::new();
    for shard in shards.clone() {
        let mut mgmt = session.file.management(shard).expect("management");
        mgmt.execute("CREATE DATABASE kept_before OWNER fastgate_owner")
            .expect("a database the template's role owns");
        let mut kept = Conn::connect(&session.file.target(shard, "kept_before")).expect("kept");
        kept.execute("CREATE TABLE note (body text); INSERT INTO note VALUES ('still here')")
            .expect("its data");
        before.push(oid_of(&mut mgmt));
    }
    let privileged = handout::copy(run_file, Some("suite::privileged")).expect("privileged copy");
    let refused = handout::drop(run_file, &privileged.name).unwrap_err();
    assert!(
        refused.cause.contains("still owns other databases"),
        "{refused}"
    );
    for shard in shards {
        let mut mgmt = session.file.management(shard).expect("management");
        assert_eq!(
            oid_of(&mut mgmt),
            before[shard],
            "the same database on shard {shard}"
        );
        let mut kept = Conn::connect(&session.file.target(shard, "kept_before")).expect("kept");
        let rows = kept.query("SELECT body FROM note").expect("its data");
        assert_eq!(rows[0][0].as_deref(), Some("still here"));
        drop(kept);
        for sql in [
            "ALTER DATABASE kept_before OWNER TO fastgate",
            "DROP DATABASE kept_before",
        ] {
            mgmt.execute(sql).expect("clean up the fixture database");
        }
    }
    handout::drop(run_file, &privileged.name).expect("the copy goes once the fixture is gone");
    let closed = session.close();
    assert!(closed.failures.is_empty(), "{:?}", closed.failures);
}

fn oid_of(mgmt: &mut Conn) -> Option<String> {
    let rows = mgmt
        .query("SELECT oid::text FROM pg_database WHERE datname = 'kept_before'")
        .expect("the database's identity");
    rows.first().and_then(|row| row[0].clone())
}
