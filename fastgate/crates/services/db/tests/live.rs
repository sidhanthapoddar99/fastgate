//! The broker against a real server: Docker and the pinned PostgreSQL image are required, and this
//! test fails without them, because a broker test that could not run must never pass.
//!
//! One test runs every scenario on one server, in a home of its own run, and stops the server at the
//! end, even after a panic. A later run stops what a killed run left behind.
//!
//! The template's build command and each case are this test binary run again, as the ignored
//! `helper` test, which does what `FG_HELPER` says. The hooks and the case find their marks folder
//! through `FG_MARKS`, a variable of the database's cases.

use crate::common::{self, Home, IMAGE, connect};
use fastgate_db::gc::Stop;
use fastgate_db::lease::By;
use fastgate_db::records::{self, RunRow};
use fastgate_db::server::Spec;
use fastgate_db::wire::Conn;
use fastgate_db::{Capacity, Database, Hook, Session, SessionOptions, ident};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

static HOME: std::sync::OnceLock<Home> = std::sync::OnceLock::new();

fn home() -> &'static Home {
    HOME.get_or_init(|| Home::new("broker"))
}

fn db_dir() -> PathBuf {
    home().db_dir()
}

fn database(name: &str, helper: &str, root: &Path, marks: &Path) -> Database {
    Database {
        project_id: "live-fixture".into(),
        name: name.into(),
        project_root: root.to_owned(),
        server: Spec {
            image: IMAGE.into(),
            initdb_args: vec!["--no-data-checksums".into()],
            settings: vec!["default_toast_compression=pglz".into()],
            container_named: true,
            shards: 1,
            max_connections: 100,
            memory: "1g".into(),
            tmpfs: "512m".into(),
        },
        schemas: vec!["test_template_a".into()],
        inputs: vec!["migrations/*.sql".into()],
        build: common::helper_command("live::helper"),
        build_env: BTreeMap::from([
            ("FG_HELPER".into(), helper.into()),
            ("FG_CONTAINER".into(), "{container}".into()),
        ]),
        build_program: None,
        env: BTreeMap::from([
            ("FG_HELPER".into(), "case".into()),
            ("FG_MARKS".into(), marks.display().to_string()),
            ("TEST_BASE".into(), "{base-url}".into()),
            ("TEST_SCHEMA".into(), "{schema}".into()),
            ("TEST_URL".into(), "{url}".into()),
            ("TEST_CONTAINER".into(), "{container}".into()),
        ]),
        before_rename: None,
        after_copy: Some(Hook {
            expand: Default::default(),
            command: vec![
                "sh".into(),
                "-c".into(),
                "echo \"$FASTGATE_DB_CASE\" > \"$FG_MARKS/$FASTGATE_DB_NAME\"".into(),
            ],
            cases: vec!["live::helper".into()],
        }),
        before_drop: Some(Hook {
            expand: Default::default(),
            command: vec![
                "sh".into(),
                "-c".into(),
                "echo \"$FASTGATE_DB_CASE\" > \"$FG_MARKS/$FASTGATE_DB_NAME.dropped\"".into(),
            ],
            cases: vec!["live::helper".into()],
        }),
        connections_per_case: 16,
        idle_stop: Duration::from_secs(1800),
    }
}

#[test]
fn live_broker() {
    if !common::in_fixture_queue("live::live_broker") {
        return;
    }
    let root = tempfile::tempdir().expect("project root");
    std::fs::create_dir(root.path().join("migrations")).expect("mkdir");
    std::fs::write(root.path().join("migrations/1_a.sql"), "one").expect("write");

    let marks = home().marks();
    let good = database("good", "build", root.path(), &marks);
    let idle = an_idle_server(&good);
    let options = SessionOptions {
        capacity: Some(Capacity {
            test_threads: 2,
            connections_per_case: 4,
        }),
        ..SessionOptions::default()
    };
    let session = common::open_with(&db_dir(), &good, &options).expect("a session opens");
    assert!(
        !idle.join("server.json").exists(),
        "a run's start stopped another server that sat unused past its limit"
    );
    assert!(
        session.opened.built_ms[0].is_some(),
        "the first open builds the template"
    );
    let again = common::open_with(&db_dir(), &good, &options).expect("a second session opens");
    assert_eq!(again.opened.template, session.opened.template);
    assert_eq!(
        again.opened.built_ms,
        vec![None],
        "the second open reuses the template"
    );
    assert!(again.close().failures.is_empty());

    cases_run_on_fresh_copies(&session, &marks);
    gc_drops_only_retired_runs(&session, &marks);
    let first = session.opened.clone();
    assert!(session.close().failures.is_empty());

    std::fs::write(root.path().join("migrations/1_a.sql"), "two").expect("write");
    let changed = common::open(&db_dir(), &good).expect("opens after a migration changed");
    assert!(
        changed.opened.built_ms[0].is_some(),
        "a changed migration builds a new template"
    );
    let second = changed.opened.template.clone();
    assert!(changed.close().failures.is_empty());
    gc_drops_only_templates_unused_for_a_week(&first, &second);

    let bad = database("bad", "build-bad", root.path(), &marks);
    let err =
        common::open(&db_dir(), &bad).expect_err("a template naming its schema as text fails");
    assert_eq!(err.code.id, "FG7007", "{err}");
    assert!(
        err.notes.iter().any(|n| n.contains("names_its_schema()")),
        "{:?}",
        err.notes
    );
}

/// The case's program and arguments, and the exit it is to give, which it reads from `marks`.
fn case_command(marks: &Path, exit: &str) -> (OsString, [OsString; 4]) {
    let program = std::env::current_exe().expect("exe").into_os_string();
    let args = common::helper_args("live::helper");
    std::fs::write(marks.join("exit"), exit).expect("write");
    (program, args)
}

/// Another server of this home, with one more setting, released and unused for two hours. Returns
/// its folder.
fn an_idle_server(db: &Database) -> PathBuf {
    let mut spec = db.server.clone();
    spec.settings.push("work_mem=8MB".into());
    let other = fastgate_db::server::ensure(&db_dir(), &spec).expect("another server");
    let dir = other.dir.clone();
    drop(other);
    let two_hours_ago = std::time::SystemTime::now() - Duration::from_secs(2 * 3600);
    std::fs::File::options()
        .write(true)
        .open(dir.join("used"))
        .and_then(|f| f.set_modified(two_hours_ago))
        .expect("the other server's mark ages");
    assert!(dir.join("server.json").is_file());
    dir
}

fn cases_run_on_fresh_copies(session: &Session, marks: &Path) {
    let run_file = &session.opened.run_file;
    for expected in ["0", "101", "0"] {
        let (program, args) = case_command(marks, expected);
        let ended = common::wrap(run_file, &program, &args).expect("the case ran");
        let code = fastgate_db::child::shell_code(&ended.status);
        assert_eq!(code.to_string(), expected, "{:?}", ended.record);
        assert!(ended.warnings.is_empty(), "{:?}", ended.warnings);
        let r = &ended.record;
        assert_eq!(r.case.as_deref(), Some("live::helper"));
        assert!(r.copy_ms < 5_000 && r.child_ms > 0, "{r:?}");
        let mark = std::fs::read_to_string(marks.join(&r.copy))
            .expect("after-copy ran with the case name");
        assert_eq!(mark.trim(), "live::helper");
        let cases = &session.file.cases_dir;
        assert!(cases.join(format!("{}.json", r.attempt)).is_file());
        assert!(
            !cases.join(format!("{}.copy.json", r.copy)).exists(),
            "a cleaned-up copy leaves no lease"
        );
    }
    let mut mgmt = mgmt(session);
    let left = records::databases(&mut mgmt).expect("databases");
    assert!(
        left.iter().all(|d| ident::run_of_copy(&d.name).is_none()),
        "every copy was dropped: {left:?}"
    );
}

/// The first template's mark is aged past a week; the second was just used. With no run holding the
/// server, `gc` drops the first and keeps the second.
fn gc_drops_only_templates_unused_for_a_week(first: &fastgate_db::Opened, second: &str) {
    let mark = db_dir()
        .join(&first.identity)
        .join("templates")
        .join(format!("{}.used", first.template));
    let week_ago = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 3600);
    std::fs::File::options()
        .write(true)
        .open(&mark)
        .and_then(|f| f.set_modified(week_ago))
        .expect("the first template's mark ages");
    let report =
        common::collect(&db_dir(), Stop::IdleFor(Duration::from_secs(86_400))).expect("gc runs");
    assert_eq!(report.dropped_templates, vec![first.template.clone()]);
    assert!(!report.dropped_templates.contains(&second.to_owned()));
}

fn mgmt(session: &Session) -> Conn {
    Conn::connect(&session.file.target(0, ident::MANAGEMENT_DB)).expect("management connection")
}

fn orphaned_copy(
    session: &Session,
    marks: &Path,
    mgmt: &mut Conn,
    [nothing, leased, unleased]: [&str; 3],
) -> fastgate_db::lease::Lease {
    let mut rf = session.file.clone();
    // The borrower must be live while after-copy runs. Closing its stdin
    // retires it deterministically before collection sees the orphan.
    let mut owner = fastgate_base::launch::spawn(
        std::process::Command::new("cat").stdin(std::process::Stdio::piped()),
    )
    .expect("copy owner");
    for run in [nothing, leased, unleased] {
        let queue_lease = common::admit(&db_dir(), marks);
        let queue_run = queue_lease.run().clone();
        queue_lease.release().expect("retire the empty queue lease");
        if run == leased {
            rf.queue_run = queue_run.clone();
        }
        let row = RunRow {
            run: run.into(),
            database: "good".into(),
            project_root: "/x".into(),
            queue_run,
            pid: owner.id(),
            started_at: String::new(),
        };
        records::reserve_run(mgmt, &row, 1).expect("recorded");
    }
    rf.run = leased.into();
    rf.cases_dir = session.file.cases_dir.with_file_name(leased);
    std::fs::create_dir_all(&rf.cases_dir).expect("mkdir");
    rf.write(&rf.cases_dir.with_extension("json"))
        .expect("run file");
    let copy = fastgate_db::lifecycle::open(&rf, Some("live::helper"), By::Wrap, owner.id());
    assert!(owner.wait().expect("reap the copy owner").success());
    let orphan = copy.expect("a leased copy").lease;
    assert!(marks.join(&orphan.name).is_file(), "after-copy ran");
    orphan
}

/// Three runs whose owner is dead: one that made nothing, one that leased a copy, and one whose copy
/// has no lease and no run file. `gc` forgets the first, cleans up and forgets the second, and keeps
/// and reports the third, whose `before-drop` cannot run. The live run's copy is kept.
fn gc_drops_only_retired_runs(session: &Session, marks: &Path) {
    let mut mgmt = mgmt(session);
    let id = || fastgate_db::wire::random_hex(ident::RUN_LEN / 2).expect("a run ID");
    let (nothing, leased, unleased) = (id(), id(), id());
    let (nothing, leased, unleased) = (nothing.as_str(), leased.as_str(), unleased.as_str());
    let orphan = orphaned_copy(session, marks, &mut mgmt, [nothing, leased, unleased]);
    let target = |db: &str| session.file.target(0, db);
    let (template, schemas) = (&session.file.template, &session.file.schemas);
    let stray =
        fastgate_db::test_fixture::copies::make(&mut mgmt, &target, template, unleased, schemas)
            .expect("copy");
    let live = fastgate_db::test_fixture::copies::make(
        &mut mgmt,
        &target,
        template,
        &session.file.run,
        schemas,
    )
    .expect("copy");
    let report =
        common::collect(&db_dir(), Stop::IdleFor(Duration::from_secs(86_400))).expect("gc runs");
    assert_eq!(report.dropped_copies, vec![orphan.name.clone()]);
    assert!(
        marks.join(format!("{}.dropped", orphan.name)).is_file(),
        "before-drop ran"
    );
    for run in [nothing, leased] {
        assert!(
            report.forgotten_runs.contains(&run.to_owned()),
            "{report:?}"
        );
    }
    assert!(!report.forgotten_runs.contains(&unleased.to_owned()));
    assert!(
        report.not_collected.iter().any(|n| n.contains(unleased)),
        "{report:?}"
    );
    assert!(
        report.stopped_servers.is_empty(),
        "a held server is not stopped"
    );
    let rows = records::databases(&mut mgmt).expect("dbs");
    assert!(
        rows.iter().all(|d| d.age_seconds.is_some()),
        "every database's age is read: {rows:?}"
    );
    let names: Vec<String> = rows.into_iter().map(|d| d.name).collect();
    assert!(names.contains(&live.name), "a live run's copy is kept");
    assert!(names.contains(&stray.name), "a copy with no lease is kept");
    for copy in [&live, &stray] {
        fastgate_db::copy::drop_copy(&mut mgmt, copy).expect("dropped");
    }
    records::forget_run(&mut mgmt, unleased).expect("forgotten");
}

/// Not a test of its own: the template build and each case, run as a child.
#[test]
#[ignore = "run by live_broker as a child"]
fn helper() {
    match std::env::var("FG_HELPER").as_deref() {
        Ok("build") => build(false),
        Ok("build-bad") => build(true),
        Ok("case") => case(),
        _ => {}
    }
}

/// The schema libpq's `psql` lands in with `url`, run inside the server's own container, which
/// `{container}` names, where the server listens on 5432; only the host and port of `url` change.
fn libpq_schema(url: &str, container: &str) -> String {
    let rest = url.strip_prefix("postgresql://").expect("a URL");
    let (auth, rest) = rest.split_once('@').expect("auth");
    let (hostport, tail) = rest.split_once('/').expect("database");
    let port = hostport.split_once(':').expect("port").1;
    let inside = format!("postgresql://{auth}@127.0.0.1:5432/{tail}");
    let published = docker(&["ps", "-q", "--filter", &format!("publish={port}")]);
    assert!(
        !published.is_empty() && container.starts_with(&published),
        "`{{container}}` is {container}, and the server on port {port} is {published}"
    );
    docker(&[
        "exec",
        container,
        "psql",
        &inside,
        "-tAc",
        "SELECT current_schema()",
    ])
}

/// What `docker` prints, once it succeeded.
fn docker(args: &[&str]) -> String {
    let out = std::process::Command::new("docker")
        .args(args)
        .output()
        .expect("docker");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn build(bad: bool) {
    let container = std::env::var("FG_CONTAINER").expect("container");
    let running = docker(&["inspect", "-f", "{{.State.Running}}", &container]);
    assert_eq!(running, "true", "`{{container}}` names the build's server");
    let base = std::env::var("FASTGATE_DB_BASE_URL").expect("base url");
    let schema = std::env::var("FASTGATE_DB_SCHEMAS").expect("schema");
    let mut c = connect(&base);
    c.execute(&format!(
        "SET search_path TO {schema};
         CREATE TABLE items (id int PRIMARY KEY, note text);
         CREATE FUNCTION add_item(i int) RETURNS void LANGUAGE sql
           SET search_path TO pg_catalog, {schema}, pg_temp AS $$ INSERT INTO items VALUES (i, 'x') $$;
         COMMENT ON SCHEMA {schema} IS 'baseline test';"
    ))
    .expect("built");
    if bad {
        c.execute(&format!(
            "CREATE FUNCTION {schema}.names_its_schema() RETURNS text LANGUAGE plpgsql AS $$ BEGIN RETURN '{schema}'; END $$;"
        ))
        .expect("built");
    }
}

fn case() {
    let schema = std::env::var("TEST_SCHEMA").expect("schema");
    assert!(
        schema.len() == 37 && schema.starts_with("test_"),
        "a fresh schema name: {schema}"
    );
    let url = std::env::var("TEST_URL").expect("url");
    let container = std::env::var("TEST_CONTAINER").expect("container");
    assert_eq!(
        libpq_schema(&url, &container),
        schema,
        "libpq reads the URL's search_path"
    );
    let var = |k: &str| std::env::var(k).unwrap_or_else(|_| panic!("{k} is set"));
    assert_eq!(var("DATABASE_URL"), url, "DATABASE_URL is the copy's");
    let copy = var("FASTGATE_DB_COPY");
    assert_eq!(var("PGDATABASE"), copy);
    assert_eq!(var("PGUSER"), copy, "the copy's own role");
    assert_eq!(var("PGHOST"), "127.0.0.1");
    assert_eq!(var("PGOPTIONS"), format!("-c search_path={schema}"));
    assert!(std::env::var_os("FASTGATE_DB_RUN_FILE").is_none());
    let mut c = connect(&std::env::var("TEST_BASE").expect("base"));
    let rows = c
        .query(&format!("SET search_path TO {schema}; SELECT add_item(1); SELECT count(*) FROM items; SELECT obj_description('{schema}'::regnamespace, 'pg_namespace')"))
        .expect("the re-pinned function writes into the renamed schema");
    assert_eq!(
        rows[1][0].as_deref(),
        Some("1"),
        "a fresh copy holds no earlier case's row"
    );
    assert_eq!(
        rows[2][0].as_deref(),
        Some("baseline test"),
        "the schema keeps its comment"
    );
    let marks = PathBuf::from(std::env::var_os("FG_MARKS").expect("marks"));
    let exit: i32 = std::fs::read_to_string(marks.join("exit"))
        .expect("exit")
        .trim()
        .parse()
        .expect("a number");
    std::process::exit(exit);
}
