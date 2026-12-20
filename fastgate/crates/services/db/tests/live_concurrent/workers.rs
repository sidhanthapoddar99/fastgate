use super::*;
use fastgate_db::Target;

const URLS: &str = "TEST_WORKER_URLS";

#[test]
fn worker_memory_covers_the_controller_and_each_private_shard() {
    let mut db = database(Path::new("."), Path::new("marks"));
    assert_eq!(db.worker_memory(1).unwrap(), 1 << 30);
    assert_eq!(db.worker_memory(15).unwrap(), 8 << 30);
    for count in [0, 16, u32::MAX] {
        assert!(db.worker_memory(count).is_err());
    }
    db.server.shards = 2;
    assert!(db.worker_memory(2).is_err());
    db.server.shards = 1;
    db.after_copy = Some(fastgate_db::spec::Hook {
        expand: Default::default(),
        command: vec![],
        cases: vec![],
    });
    assert!(db.worker_memory(2).is_err());
    db.before_drop = db.after_copy.take();
    assert!(db.worker_memory(2).is_err());
    db.before_drop = None;
    db.server.memory = format!("{}b", u64::MAX);
    assert!(db.worker_memory(1).is_err());
}

#[test]
fn controller_workers_live() {
    in_live_fixture(
        "live_concurrent::workers::controller_workers_live",
        |root| {
            let dir = home().db_dir();
            let db = database(root, &home().marks());
            let lease = application(&dir, root, &db);
            let share = (&lease, common::maintain_borrower as _);
            let open = |db: &Database, count, key: &str| {
                Target::open_workers(
                    &dir,
                    db,
                    share,
                    BTreeMap::new(),
                    build_time(),
                    (count, key),
                    drop,
                )
            };
            rejects_invalid_requests(&db, |db, count, key| open(db, count, key).is_err());
            let (target, bound) = open(&db, 2, URLS).unwrap();
            assert!(target.copy("extra").is_err());
            assert!(
                open(&db, 2, URLS).is_err(),
                "another run cannot borrow a private shard"
            );
            check_workers(&target, &bound);
            assert!(
                fastgate_db::status::home_containers(&dir)
                    .unwrap()
                    .is_empty()
            );
            let (next, _) = open(&db, 2, URLS).expect("cleanup returns every reservation");
            assert!(next.close().is_empty());
        },
    );
}

#[test]
fn controller_rollback_stops_only_the_isolated_server() {
    in_live_fixture(
        "live_concurrent::workers::controller_rollback_stops_only_the_isolated_server",
        |root| {
            let dir = home().db_dir();
            let db = database(root, &home().marks());
            let ordinary = common::open(&dir, &db).unwrap();
            assert!(ordinary.close().failures.is_empty());
            let containers = || fastgate_db::status::home_containers(&dir).unwrap();
            let warm = containers();
            assert_eq!(warm.len(), 1);
            let lease = application(&dir, root, &db);
            let open = |db: &Database| open_one(&dir, db, &lease);
            let mut missing = db.clone();
            missing.inputs.clear();
            assert!(
                open(&missing)
                    .unwrap_err()
                    .cause
                    .contains("names no inputs")
            );
            assert_eq!(containers(), warm);
            let mut bad_binding = db.clone();
            bad_binding.env.insert("INVALID".into(), "{unknown}".into());
            assert!(
                open(&bad_binding)
                    .unwrap_err()
                    .cause
                    .contains("placeholder")
            );
            assert_eq!(containers(), warm);
            let target = open(&db).unwrap();
            assert_eq!(containers().len(), 3);
            assert!(target.close().is_empty());
            assert_eq!(containers(), warm);
        },
    );
}

fn open_one(
    dir: &Path,
    db: &Database,
    lease: &fastgate_queue::Lease,
) -> fastgate_diag::Result<Target> {
    Target::open_workers(
        dir,
        db,
        (lease, common::maintain_borrower),
        BTreeMap::new(),
        build_time(),
        (1, URLS),
        drop,
    )
    .map(|(target, _)| target)
}

/// A target's deadline that leaves its template build time to run; the build ends there.
fn build_time() -> Instant {
    Instant::now() + std::time::Duration::from_secs(120)
}

fn application(dir: &Path, root: &Path, db: &Database) -> fastgate_queue::Lease {
    let mut request = common::request(root);
    request.ask.threads_min = 2;
    request.ask.threads_max = 2;
    request.ask.memory = 2 << 30;
    let mut queue = common::queue(dir);
    assert!(queue.enclosing_for_run(false).unwrap().is_none());
    let mut lease = queue
        .admit(request, fastgate_schedule::Wait::No, &mut |_| {})
        .unwrap();
    assert!(
        Target::open_workers(
            dir,
            db,
            (&lease, common::maintain_borrower),
            BTreeMap::new(),
            Instant::now(),
            (2, URLS),
            drop,
        )
        .is_err()
    );
    lease
        .reserve_external_memory(db.worker_memory(2).unwrap())
        .unwrap();
    lease
}

fn rejects_invalid_requests(db: &Database, rejected: impl Fn(&Database, u32, &str) -> bool) {
    assert!(rejected(db, 3, URLS));
    let mut large = db.clone();
    large.server.memory = "600m".into();
    assert!(rejected(&large, 2, URLS));
    for key in [
        "",
        "1DB",
        "PGUSER",
        "DATABASE_URL",
        "FASTGATE_DB_RUN_FILE",
        "TEST_SCHEMA",
    ] {
        assert!(rejected(db, 2, key));
    }
}

fn check_workers(target: &Target, bound: &fastgate_db::bind::Bound) {
    assert!(!bound.set.contains_key("PGOPTIONS"));
    assert!(
        !bound.set.keys().any(|key| key.starts_with("PG")),
        "controller defaults must not redirect worker connections"
    );
    let base = &bound.set["DATABASE_URL"];
    reaches_its_own_schema(base);
    assert!(
        connect(base)
            .execute("CREATE DATABASE worker_extra")
            .is_err()
    );
    let urls = bound.set[URLS].split_ascii_whitespace().collect::<Vec<_>>();
    assert_eq!(urls.len(), 2);
    urls.iter().for_each(|url| reaches_its_own_schema(url));
    let mut first = connect(urls[0]);
    let mut second = connect(urls[1]);
    // pytest-xdist names a worker's own database after the one it was given, plus `_gw<n>`.
    let extra = |url: &str| {
        let path = url.split_once('?').map_or(url, |(path, _)| path);
        format!("{}_gw0", path.rsplit('/').next().unwrap())
    };
    let first_extra = extra(urls[0]);
    for (worker, name) in [
        (&mut first, first_extra.clone()),
        (&mut second, extra(urls[1])),
    ] {
        let create = format!("CREATE DATABASE {}", fastgate_db::wire::ident(&name));
        worker.execute(&create).unwrap();
        assert!(
            worker
                .execute("CREATE DATABASE forbidden_owner OWNER fastgate_owner")
                .is_err()
        );
    }
    first
        .execute(&format!(
            "DROP DATABASE {}",
            fastgate_db::wire::ident(&first_extra)
        ))
        .unwrap();
    // The second worker's suite stops without its teardown. Its database bears its copy's name
    // but is no copy, and it goes with the fleet, which the close removes whole.
    let failures = target.close();
    assert!(failures.is_empty(), "{failures:?}");
    assert!(
        second.query("SELECT 1").is_err(),
        "the copy and what its login created are dropped, connections and all"
    );
}

/// A URL sets the search path to its copy's renamed schema, as a copy's `{url}` does, so a plain
/// query finds the template's tables.
fn reaches_its_own_schema(url: &str) {
    let (_, schema) = url
        .split_once("?options=-c%20search_path%3D")
        .unwrap_or_else(|| panic!("no search path in {}", url.rsplit('@').next().unwrap()));
    assert!(schema.starts_with("test_"), "{schema}");
    let found = connect(url)
        .query(&format!(
            "SELECT count(*) FROM pg_namespace WHERE nspname = '{schema}';
             SELECT pg_has_role(current_user, extowner, 'USAGE') FROM pg_extension
               WHERE extname = 'pageinspect'"
        ))
        .expect("asked");
    assert_eq!(found[0][0].as_deref(), Some("1"), "{schema}");
    assert_eq!(
        found[1][0].as_deref(),
        Some("t"),
        "the copy's role has the rights of the extension's owner"
    );
}

#[test]
fn unwinding_pool_guard_retires_its_own_servers() {
    in_live_fixture(
        "live_concurrent::workers::unwinding_pool_guard_retires_its_own_servers",
        |root| {
            let dir = home().db_dir();
            let db = database(root, &home().marks());
            let lease = application(&dir, root, &db);
            let target = open_one(&dir, &db, &lease).unwrap();
            drop(target);
            assert!(
                fastgate_db::status::home_containers(&dir)
                    .unwrap()
                    .is_empty()
            );
        },
    );
}
