//! Templates against a real server: the text check over every kind of stored text, the re-pin of a
//! procedure's path, an input edited during a build, a final name left unmarked, a long build lock,
//! a copy name that is already taken, and the role a case signs in as. Docker and the pinned image are required, and the test fails without them.
//!
//! The build command is this test binary run again, as the ignored `helper` test, which does what
//! `FG_HELPER` says. It uses a home of its own, and stops its server at the end.

use crate::common::Home;
use fast_gate_db::ident::{self, Identity};
use fast_gate_db::server::{self, Spec};
use fast_gate_db::wire::{Conn, Endpoint, Target};
use fast_gate_db::{Database, copy, template};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const IMAGE: &str = "postgres:19.0-alpine";

static HOME: std::sync::OnceLock<Home> = std::sync::OnceLock::new();

fn home() -> &'static Home {
    HOME.get_or_init(|| Home::new("template"))
}

fn db_dir() -> PathBuf {
    home().db_dir()
}

fn database(root: &Path, helper: &str, schemas: &[&str]) -> Database {
    let me = std::env::current_exe().expect("exe").display().to_string();
    Database {
        project_id: "template-fixture".into(),
        name: helper.into(),
        project_root: root.to_owned(),
        server: Spec {
            image: IMAGE.into(),
            initdb_args: vec!["--no-data-checksums".into()],
            settings: vec![],
            shards: 1,
            max_connections: 50,
            memory: "512m".into(),
            tmpfs: "256m".into(),
        },
        schemas: schemas.iter().map(|s| s.to_string()).collect(),
        inputs: vec!["migrations/*.sql".into()],
        build: vec![
            me,
            "live_template::helper".into(),
            "--exact".into(),
            "--ignored".into(),
            "--nocapture".into(),
        ],
        build_env: BTreeMap::from([
            ("FG_HELPER".into(), helper.into()),
            (
                "FG_INPUT".into(),
                root.join("migrations/1.sql").display().to_string(),
            ),
        ]),
        env: BTreeMap::new(),
        after_copy: None,
        before_drop: None,
        idle_stop: Duration::from_secs(1800),
    }
}

fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("root");
    std::fs::create_dir(root.path().join("migrations")).expect("mkdir");
    std::fs::write(root.path().join("migrations/1.sql"), "one").expect("write");
    root
}

/// Build the template of `db` on a server, returning the server and the template's name.
fn build(
    db: &Database,
) -> (
    server::Server,
    String,
    fast_gate_diag::Result<template::Ready>,
) {
    let s = server::ensure(&db_dir(), &db.server).expect("a server");
    let name = ident::template_name(&template::key(db, &s.identity).expect("a key"));
    let ready = template::ensure(&s, 0, db, &name);
    (s, name, ready)
}

#[test]
fn templates_live() {
    if !crate::common::in_fixture_queue("live_template::templates_live") {
        return;
    }
    every_kind_of_stored_text_is_found();
    references_across_schemas_pass_and_a_pinned_procedure_is_repinned();
    an_input_edited_during_the_build_drops_it();
    a_transient_input_edit_prevents_publication();
    a_warm_template_rechecks_the_inputs_after_waiting();
    an_unmarked_final_name_is_preserved();
    a_long_build_lock_outlasts_the_socket_timeout();
    a_taken_copy_name_is_left_alone_and_another_is_drawn();
    a_case_signs_in_as_its_own_role_and_reaches_only_its_copy();
    the_trial_rejects_a_role_from_another_run();
}

#[test]
fn gc_keeps_an_unmarked_build_and_the_shard_that_holds_it() {
    if !crate::common::in_fixture_queue(
        "live_template::gc_keeps_an_unmarked_build_and_the_shard_that_holds_it",
    ) {
        return;
    }
    let home = Home::new("marked-gc");
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let dir = home.db_dir();
    let server = server::ensure(&dir, &db.server).expect("a throwaway shard");
    let name = ident::template_name(&template::key(&db, &server.identity).unwrap());
    template::ensure(&server, 0, &db, &name).unwrap();
    let target = server.target(0, ident::MANAGEMENT_DB);
    let mut connection = Conn::connect(&target).unwrap();
    connection
        .execute(&format!("ALTER DATABASE {name} RENAME TO fgb_owned"))
        .unwrap();
    connection.execute("CREATE DATABASE fgb_unmarked").unwrap();
    drop(connection);
    drop(server);

    let report = crate::common::collect(&dir, fast_gate_db::gc::Stop::Unheld).unwrap();
    assert_eq!(report.dropped_builds, ["fgb_owned"]);
    assert!(report.stopped_servers.is_empty(), "{report:?}");
    assert!(!report.kept.is_empty(), "{report:?}");
    let mut connection = Conn::connect(&target).expect("the shard stayed");
    assert_eq!(
        connection
            .query("SELECT datname FROM pg_database WHERE datname LIKE 'fgb_%'")
            .unwrap(),
        vec![vec![Some("fgb_unmarked".to_owned())]]
    );
    connection.execute("DROP DATABASE fgb_unmarked").unwrap();
}

fn a_transient_input_edit_prevents_publication() {
    let root = project();
    let db = database(root.path(), "edits-reverted", &["test_one"]);
    let (_server, _name, ready) = build(&db);
    let error = ready.expect_err("the migration was briefly different");
    assert!(error.cause.contains("changed while the build"));
    assert_eq!(
        std::fs::read_to_string(root.path().join("migrations/1.sql")).unwrap(),
        "one"
    );
}

fn a_warm_template_rechecks_the_inputs_after_waiting() {
    let root = project();
    let db = database(root.path(), "clean", &["test_one"]);
    let (server, name, ready) = build(&db);
    ready.unwrap();
    let mut holder = server.management(0).unwrap();
    template::wait_build_lock(&mut holder, &name, Duration::from_secs(5)).unwrap();
    std::thread::scope(|threads| {
        let (entered, starting) = std::sync::mpsc::channel();
        let server = &server;
        let db = &db;
        let name = &name;
        let waiting = threads.spawn(move || {
            entered.send(()).unwrap();
            template::ensure(server, 0, db, name)
        });
        starting.recv().unwrap();
        std::fs::write(
            root.path().join("migrations/1.sql"),
            "changed while waiting",
        )
        .unwrap();
        drop(holder);
        let error = waiting
            .join()
            .unwrap()
            .expect_err("the caller's warm key went stale");
        assert!(error.cause.contains("changed"));
    });
}

fn the_trial_rejects_a_role_from_another_run() {
    let root = project();
    let db = database(root.path(), "trial-fence", &["test_fence"]);
    let server = server::ensure(&db_dir(), &db.server).unwrap();
    let mut management = server.management(0).unwrap();
    management
        .execute("CREATE ROLE fixture_fence_probe LOGIN")
        .unwrap();
    let name = ident::template_name(&template::key(&db, &server.identity).unwrap());
    template::ensure(&server, 0, &db, &name).expect("the trial must be fenced at its first DDL");
    management.execute("DROP ROLE fixture_fence_probe").unwrap();
}

fn every_kind_of_stored_text_is_found() {
    let root = project();
    let (_s, _name, ready) = build(&database(root.path(), "literals", &["test_lit"]));
    let e = ready.expect_err("refused");
    let notes = e.notes.join("\n");
    for kind in [
        "view ",
        "default or generated column ",
        "constraint ",
        "index ",
        "(BEGIN ATOMIC body)",
        "policy ",
        "trigger ",
        "row(s) of ",
    ] {
        assert!(notes.contains(kind), "{kind} not found in:\n{notes}");
    }
    assert!(
        !notes.contains("apply_log"),
        "an identifier that only holds the name as a part is not a match:\n{notes}"
    );
}

fn references_across_schemas_pass_and_a_pinned_procedure_is_repinned() {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let (s, name, ready) = build(&db);
    ready.expect("references by OID are not text");
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let made = copy::make(
        &mut mgmt,
        &|d| s.target(0, d),
        &name,
        "0123456789abcdef",
        &db.schemas,
    )
    .expect("a copy");
    let mut c = Conn::connect(&s.target(0, &made.name)).expect("the copy");
    let rows = c
        .query("SELECT array_to_string(proconfig, ';') FROM pg_proc WHERE proname = 'pinned'")
        .expect("the procedure");
    let config = rows[0][0].clone().unwrap_or_default();
    assert_eq!(
        config,
        format!("search_path=\"odd, name\", pg_catalog, {}", made.schemas[0]),
        "re-pinned, the quoted element kept whole"
    );
    c.execute(&format!("CALL {}.pinned()", made.schemas[0]))
        .expect("the procedure runs in the copy");
    let rows = c
        .query(&format!("SELECT count(*) FROM {}.v", made.schemas[1]))
        .expect("the cross-schema view reads the renamed table");
    assert_eq!(rows[0][0].as_deref(), Some("1"));
    drop(c);
    copy::drop_copy(&mut mgmt, &made).expect("dropped");
}

fn an_input_edited_during_the_build_drops_it() {
    let root = project();
    let (s, name, ready) = build(&database(root.path(), "edits", &["test_edit"]));
    let e = ready.expect_err("refused");
    assert!(e.cause.contains("changed while"), "{}", e.cause);
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let left = mgmt
        .query(&format!(
            "SELECT count(*) FROM pg_database WHERE datname = '{name}' OR starts_with(datname, 'fgb_{}')",
            &name[4..]
        ))
        .expect("listed");
    assert_eq!(
        left[0][0].as_deref(),
        Some("0"),
        "no template and no build is left"
    );
}

fn an_unmarked_final_name_is_preserved() {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let s = server::ensure(&db_dir(), &db.server).expect("a server");
    let name = ident::template_name(&template::key(&db, &s.identity).expect("a key"));
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    template::drop_database(&mut mgmt, &name, &s.password).expect("cleared");
    mgmt.execute(&format!("CREATE DATABASE \"{name}\""))
        .expect("an unmarked final name, as a crash between rename and mark left one");
    assert!(template::ensure(&s, 0, &db, &name).is_err());
    assert!(
        Conn::connect(&s.target(0, &name)).is_ok(),
        "kept the lookalike"
    );
    mgmt.execute(&format!("DROP DATABASE \"{name}\""))
        .expect("fixture cleanup");
}

fn a_long_build_lock_outlasts_the_socket_timeout() {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let s = server::ensure(&db_dir(), &db.server).expect("a server");
    let mut holder = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    holder
        .execute("SELECT pg_advisory_lock(hashtextextended('fastgate-template:fgt_lockcheck', 0))")
        .expect("held");
    let mut short = s.target(0, ident::MANAGEMENT_DB);
    short.timeout = Duration::from_secs(1);
    let mut waiter = Conn::connect(&short).expect("signs in");
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(2500));
        drop(holder);
    });
    let started = Instant::now();
    template::wait_build_lock(&mut waiter, "fgt_lockcheck", Duration::from_secs(30))
        .expect("the lock comes once its holder lets go");
    assert!(started.elapsed() >= Duration::from_secs(2));
    releaser.join().expect("joined");
}

fn a_taken_copy_name_is_left_alone_and_another_is_drawn() {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let (s, template, ready) = build(&db);
    ready.expect("built");
    let run = "0123456789abcdef";
    let mut planned = copy::plan(run, db.schemas.len()).expect("a plan");
    let taken = planned.name.clone();
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    mgmt.execute(&format!("CREATE DATABASE \"{taken}\""))
        .expect("another run's copy");
    Conn::connect(&s.target(0, &taken))
        .and_then(|mut c| c.execute("CREATE TABLE kept (id int)"))
        .expect("its data");
    let target = |d: &str| s.target(0, d);
    let first = copy::create(&mut mgmt, &target, &template, &db.schemas, &planned);
    assert_eq!(first.expect("no error"), copy::Created::Taken);
    planned.name = ident::copy_name(run, &"b".repeat(ident::SUFFIX_LEN));
    let second = copy::create(&mut mgmt, &target, &template, &db.schemas, &planned);
    assert_eq!(second.expect("no error"), copy::Created::Made);
    let made = planned;
    let rows = Conn::connect(&s.target(0, &taken))
        .and_then(|mut c| c.query("SELECT count(*) FROM pg_tables WHERE tablename = 'kept'"))
        .expect("the taken database is still there");
    assert_eq!(rows[0][0].as_deref(), Some("1"), "its data is untouched");
    copy::drop_copy(&mut mgmt, &made).expect("dropped");
    mgmt.execute(&format!(
        "DROP DATABASE {}",
        fast_gate_db::wire::ident(&taken)
    ))
    .unwrap();
}

fn a_case_signs_in_as_its_own_role_and_reaches_only_its_copy() {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let (s, template, ready) = build(&db);
    ready.expect("built");
    let port = s.record.shards[0].port;
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let make = |mgmt: &mut Conn| {
        copy::make(
            mgmt,
            &|d| s.target(0, d),
            &template,
            "0123456789abcdef",
            &db.schemas,
        )
        .expect("a copy")
    };
    let (a, b) = (make(&mut mgmt), make(&mut mgmt));
    let mut c = Conn::connect(&a.target(port, &a.name)).expect("its own copy");
    let who = c
        .query("SELECT current_user, rolsuper FROM pg_roles WHERE rolname = current_user")
        .expect("who");
    assert_eq!(who[0][0].as_deref(), Some(a.name.as_str()));
    assert_eq!(who[0][1].as_deref(), Some("f"), "not a superuser");
    let one = &a.schemas[0];
    c.execute(&format!(
        "BEGIN;
         SET LOCAL session_replication_role = replica;
         TRUNCATE {one}.t;
         ALTER TABLE {one}.t ADD COLUMN x int;
         CREATE TABLE {one}.n (id int);
         CREATE TEMP TABLE scratch (id int);
         COMMIT;"
    ))
    .expect("what a test does to its own copy");
    for other in [
        b.name.as_str(),
        ident::MANAGEMENT_DB,
        "postgres",
        "template1",
        &template,
    ] {
        assert!(
            Conn::connect(&a.target(port, other)).is_err(),
            "a case's role must not reach {other}"
        );
    }
    drop(c);
    copy::drop_copy(&mut mgmt, &a).expect("dropped");
    let left = mgmt
        .query(&format!(
            "SELECT count(*) FROM pg_roles WHERE rolname = '{}'",
            a.name
        ))
        .expect("roles");
    assert_eq!(
        left[0][0].as_deref(),
        Some("0"),
        "the role goes with its copy"
    );
    mgmt.execute(&format!("DROP DATABASE \"{}\" WITH (FORCE)", b.name))
        .expect("a crash between the two drops");
    assert_eq!(
        fast_gate_db::roles::lost(&mut mgmt).expect("listed"),
        vec![b.name.clone()]
    );
    copy::drop_copy(&mut mgmt, &b).expect("the role alone");
}

#[test]
fn two_worktrees_with_one_command_and_different_scripts_get_different_keys() {
    let identity = Identity::new("sha256:aa", &[], &[], &[]);
    let keys: Vec<String> = ["one", "two"]
        .iter()
        .map(|content| {
            let root = project();
            std::fs::write(root.path().join("migrate.ts"), content).expect("write");
            let mut db = database(root.path(), "clean", &["test_one"]);
            db.build = vec!["bun".into(), "migrate.ts".into()];
            template::key(&db, &identity).expect("a key")
        })
        .collect();
    assert_ne!(keys[0], keys[1]);
    let root = project();
    let mut db = database(root.path(), "clean", &["test_one"]);
    let original = template::key(&db, &identity).unwrap();
    db.project_id = "another-project".into();
    assert_ne!(template::key(&db, &identity).unwrap(), original);
    db.inputs.clear();
    assert!(template::key(&db, &identity).is_err(), "no inputs, no key");
}

#[test]
#[ignore = "run by templates_live as a build command"]
fn helper() {
    let base = std::env::var("FASTGATE_DB_BASE_URL").expect("base url");
    let schema = std::env::var("FASTGATE_DB_SCHEMAS").expect("schema");
    let mut c = connect(&base);
    let s = &schema;
    let sql = match std::env::var("FG_HELPER").as_deref() {
        Ok("literals") => format!(
            "SET search_path TO {s};
             CREATE TABLE t (id int PRIMARY KEY, note text DEFAULT '{s}.x', CHECK (note <> '{s}.y'));
             CREATE TABLE apply_log (n text);
             INSERT INTO apply_log VALUES ('my_{s}_z');
             CREATE VIEW v AS SELECT '{s}' AS n;
             CREATE INDEX ON t ((note || '{s}'));
             CREATE FUNCTION f() RETURNS text LANGUAGE sql BEGIN ATOMIC SELECT '{s}.t'; END;
             ALTER TABLE t ENABLE ROW LEVEL SECURITY;
             CREATE POLICY p ON t USING (note <> '{s}');
             CREATE FUNCTION trg() RETURNS trigger LANGUAGE plpgsql AS $$BEGIN RETURN NEW; END$$;
             CREATE TRIGGER tr BEFORE INSERT ON t FOR EACH ROW WHEN (NEW.note <> '{s}') EXECUTE FUNCTION trg();
             INSERT INTO t VALUES (1, 'see {s}.t');"
        ),
        Ok("clean") if s == "test_one" => format!(
            "SET search_path TO {s};
             CREATE TABLE {s}.t (id int);
             INSERT INTO {s}.t VALUES (1);
             COMMENT ON SCHEMA {s} IS 'stamp';
             CREATE PROCEDURE {s}.pinned() LANGUAGE sql SET search_path = \"odd, name\", pg_catalog, TEST_ONE AS $$ SELECT count(*) FROM t $$;"
        ),
        Ok("clean") => format!("CREATE VIEW {s}.v AS SELECT * FROM test_one.t;"),
        Ok("edits") => {
            let input = std::env::var("FG_INPUT").expect("input");
            std::fs::write(input, "edited during the build").expect("edit");
            format!("CREATE TABLE {s}.t (id int);")
        }
        Ok("edits-reverted") => {
            let input = std::env::var("FG_INPUT").expect("input");
            let original = std::fs::read(&input).unwrap();
            std::fs::write(&input, "temporary migration").unwrap();
            std::fs::write(&input, original).unwrap();
            format!("CREATE TABLE {s}.t (id int);")
        }
        Ok("trial-fence") => String::from(
            "SET ROLE NONE;
             CREATE FUNCTION public.check_trial_acl() RETURNS event_trigger LANGUAGE plpgsql AS $$
             BEGIN
                 IF has_database_privilege('fixture_fence_probe', current_database(), 'CONNECT') THEN
                     RAISE EXCEPTION 'the trial allows an unrelated login';
                 END IF;
             END;
             $$;
             CREATE EVENT TRIGGER check_trial_acl ON ddl_command_start
                 WHEN TAG IN ('ALTER SCHEMA') EXECUTE FUNCTION public.check_trial_acl();",
        ),
        _ => return,
    };
    c.execute(&sql).expect("built");
}

fn connect(base: &str) -> Conn {
    let rest = base.strip_prefix("postgresql://").expect("a URL");
    let (auth, rest) = rest.split_once('@').expect("auth");
    let (user, password) = auth.split_once(':').expect("password");
    let (hostport, database) = rest.split_once('/').expect("database");
    let (host, port) = hostport.split_once(':').expect("port");
    Conn::connect(&Target {
        endpoint: Endpoint::Tcp {
            host: host.into(),
            port: port.parse().expect("port"),
        },
        user: user.into(),
        password: Some(password.into()),
        database: database.into(),
        timeout: Duration::from_secs(10),
    })
    .expect("connects")
}
