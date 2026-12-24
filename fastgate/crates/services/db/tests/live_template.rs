//! Templates against a real server: the text check over every kind of stored text, the re-pin of a
//! procedure's path, an input edited during a build, a final name left unmarked, a long build lock,
//! a copy name that is already taken, and the role a case signs in as. Docker and the pinned image are required, and the test fails without them.
//!
//! The build command is this test binary run again, as the ignored `helper` test, which does what
//! `FG_HELPER` says. It uses a home of its own, and stops its server at the end.

use crate::common::{Home, connect, helper_command, spec};
use fastgate_db::ident::{self, Identity};
use fastgate_db::server;
use fastgate_db::test_fixture::copies;
use fastgate_db::wire::Conn;
use fastgate_db::{Database, copy, template};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod build_lock;

static HOME: std::sync::OnceLock<Home> = std::sync::OnceLock::new();

fn home() -> &'static Home {
    HOME.get_or_init(|| Home::new("template"))
}

fn db_dir() -> PathBuf {
    home().db_dir()
}

fn database(root: &Path, helper: &str, schemas: &[&str]) -> Database {
    let mut build_env = BTreeMap::from([("FG_HELPER".into(), helper.into())]);
    // Only the builders that write in the project need an absolute path in their key.
    if matches!(helper, "edits" | "edits-reverted" | "beside") {
        let input = root.join("migrations/1.sql").display().to_string();
        build_env.insert("FG_INPUT".into(), input);
    }
    Database {
        project_id: "template-fixture".into(),
        name: helper.into(),
        project_root: root.to_owned(),
        server: spec(),
        schemas: schemas.iter().map(|s| s.to_string()).collect(),
        inputs: vec!["migrations/*.sql".into()],
        build: helper_command("live_template::helper"),
        build_env,
        build_program: None,
        env: BTreeMap::new(),
        before_rename: None,
        after_copy: None,
        before_drop: None,
        connections_per_case: 16,
        idle_stop: Duration::from_secs(1800),
    }
}

fn project() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("root");
    std::fs::create_dir(root.path().join("migrations")).expect("mkdir");
    std::fs::write(root.path().join("migrations/1.sql"), "one").expect("write");
    root
}

/// Each scenario supplies its own inputs. The fixture shares one verified server.
fn build(
    server: &server::Server,
    db: &Database,
) -> (String, fastgate_diag::Result<template::Ready>) {
    let name = ident::template_name(&template::key(db, &server.identity).expect("a key"));
    let ready = template::ensure(server, 0, db, &name);
    (name, ready)
}

#[test]
fn templates_live() {
    if !crate::common::in_fixture_queue("live_template::templates_live") {
        return;
    }
    let server = server::ensure(&db_dir(), &spec()).expect("a server");
    every_kind_of_stored_text_is_found(&server);
    references_across_schemas_pass_and_a_pinned_procedure_is_repinned(&server);
    an_input_edited_during_the_build_drops_it(&server);
    a_transient_input_edit_prevents_publication(&server);
    a_build_that_cannot_watch_its_inputs_compares_them(&server);
    a_warm_template_rechecks_the_inputs_after_waiting(&server);
    an_unmarked_final_name_is_preserved(&server);
    build_lock::a_long_build_lock_outlasts_the_socket_timeout(&server);
    a_taken_copy_name_is_left_alone_and_another_is_drawn(&server);
    a_case_signs_in_as_its_own_role_and_reaches_only_its_copy(&server);
    the_trial_rejects_a_role_from_another_run(&server);
    postgres_refuses_each_schema_the_loader_refuses(&server);
    a_build_makes_what_only_a_superuser_may_and_a_copy_owns_the_rest(&server);
}

/// A migration creates what only a superuser may, as on the project's own image: extensions that
/// need one, and an event trigger. What it makes belongs to the owner role in each copy, whose own
/// role stays no superuser; an event trigger and a foreign-data wrapper, which only a superuser
/// may own, stay with the server's.
fn a_build_makes_what_only_a_superuser_may_and_a_copy_owns_the_rest(s: &server::Server) {
    let root = project();
    let db = database(root.path(), "superuser", &["test_one"]);
    let (template, ready) = build(s, &db);
    ready.expect("the build may create what needs a superuser");
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let copy = copies::make(
        &mut mgmt,
        &|d| s.target(0, d),
        &template,
        "0123456789abcdef",
        &db.schemas,
    )
    .expect("a copy");
    let port = s.record.shards[0].port;
    let mut c = Conn::connect(&copy.target(port, &copy.name)).expect("its own copy");
    let one = &copy.schemas[0];
    let rows = c
        .query(&format!(
            "SELECT rolsuper FROM pg_roles WHERE rolname = current_user;
             SELECT string_agg(extname || '=' || extowner::regrole, ',' ORDER BY extname)
               FROM pg_extension WHERE extname <> 'plpgsql';
             SELECT string_agg(DISTINCT relowner::regrole::text, ',') FROM pg_class
               WHERE relnamespace IN ('{one}'::regnamespace, 'public'::regnamespace);
             SELECT evtowner::regrole FROM pg_event_trigger;
             SELECT fdwowner::regrole FROM pg_foreign_data_wrapper;"
        ))
        .expect("asked");
    let said: Vec<Option<&str>> = rows.iter().map(|r| r[0].as_deref()).collect();
    assert_eq!(
        said,
        [
            Some("f"),
            Some("pageinspect=fastgate_owner,postgres_fdw=fastgate_owner"),
            Some("fastgate_owner"),
            Some(server::USER),
            Some(server::USER),
        ]
    );
    c.execute(&format!(
        "INSERT INTO {one}.t VALUES (1); ALTER TABLE {one}.t ADD COLUMN x int;
         INSERT INTO public.shared VALUES (1); ALTER TABLE public.shared ADD COLUMN x int;"
    ))
    .expect("a copy's role owns what the build made, in its schemas and outside them");
    drop(c);
    copy::drop_copy(&mut mgmt, &copy).expect("dropped");
}

/// The loader refuses `public`, `information_schema` and every `pg_` name in `schemas`, because the
/// build's `CREATE SCHEMA` fails for each on a real server: the first two exist in every new
/// database, and the prefix is reserved.
fn postgres_refuses_each_schema_the_loader_refuses(server: &server::Server) {
    let mut mgmt = Conn::connect(&server.target(0, ident::MANAGEMENT_DB)).expect("management");
    for (schema, sqlstate) in [
        ("public", "42P06"),
        ("information_schema", "42P06"),
        ("pg_app", "42939"),
    ] {
        match mgmt.execute(&format!("CREATE SCHEMA {schema}")) {
            Err(fastgate_db::wire::PgError::Server { code, .. }) => {
                assert_eq!(code, sqlstate, "{schema}")
            }
            other => panic!("{schema}: {other:?}"),
        }
    }
    mgmt.execute("CREATE SCHEMA app_probe; DROP SCHEMA app_probe")
        .expect("a schema of the project's own");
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

    let report = crate::common::collect(&dir, fastgate_db::gc::Stop::Unheld).unwrap();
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

fn a_transient_input_edit_prevents_publication(s: &server::Server) {
    let root = project();
    let db = database(root.path(), "edits-reverted", &["test_one"]);
    let (_name, ready) = build(s, &db);
    let error = ready.expect_err("the migration was briefly different");
    assert!(error.cause.contains("changed while the build"));
    assert_eq!(
        std::fs::read_to_string(root.path().join("migrations/1.sql")).unwrap(),
        "one"
    );
}

/// An account can have no watch left. The template is built and kept all the same, also beside a file
/// that comes to a folder above the inputs, and an edit that is undone during the build is seen.
fn a_build_that_cannot_watch_its_inputs_compares_them(s: &server::Server) {
    fastgate_db::test_fixture::without_watches(|| {
        let root = project();
        let (_, ready) = build(s, &database(root.path(), "beside", &["test_one"]));
        ready.expect("the template is built and kept");
        assert!(root.path().join("beside").exists(), "the build ran");
        a_transient_input_edit_prevents_publication(s);
    });
}

fn a_warm_template_rechecks_the_inputs_after_waiting(server: &server::Server) {
    let root = project();
    let db = database(root.path(), "clean", &["test_one"]);
    let (name, ready) = build(server, &db);
    ready.unwrap();
    let mut holder = server.management(0).unwrap();
    template::wait_build_lock(&mut holder, &name, Duration::from_secs(5)).unwrap();
    std::thread::scope(|threads| {
        let (entered, starting) = std::sync::mpsc::channel();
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

fn the_trial_rejects_a_role_from_another_run(server: &server::Server) {
    let root = project();
    let db = database(root.path(), "trial-fence", &["test_fence"]);
    let mut management = server.management(0).unwrap();
    management
        .execute("CREATE ROLE fixture_fence_probe LOGIN")
        .unwrap();
    let (_, ready) = build(server, &db);
    ready.expect("the trial must be fenced at its first DDL");
    management.execute("DROP ROLE fixture_fence_probe").unwrap();
}

fn every_kind_of_stored_text_is_found(s: &server::Server) {
    let root = project();
    let (_name, ready) = build(s, &database(root.path(), "literals", &["test_lit"]));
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

fn references_across_schemas_pass_and_a_pinned_procedure_is_repinned(s: &server::Server) {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let (name, ready) = build(s, &db);
    let ready = ready.expect("references by OID are not text");
    assert!(
        ready.built_ms.is_some(),
        "the first scenario builds the template"
    );
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let made = copies::make(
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

fn an_input_edited_during_the_build_drops_it(s: &server::Server) {
    let root = project();
    let (name, ready) = build(s, &database(root.path(), "edits", &["test_edit"]));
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

fn an_unmarked_final_name_is_preserved(s: &server::Server) {
    let root = project();
    let mut db = database(root.path(), "clean", &["test_one", "test_two"]);
    db.project_id.push_str("-unmarked");
    let name = ident::template_name(&template::key(&db, &s.identity).expect("a key"));
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    template::drop_database(&mut mgmt, &name, &s.password).expect("cleared");
    mgmt.execute(&format!("CREATE DATABASE \"{name}\""))
        .expect("an unmarked final name, as a crash between rename and mark left one");
    assert!(template::ensure(s, 0, &db, &name).is_err());
    assert!(
        Conn::connect(&s.target(0, &name)).is_ok(),
        "kept the lookalike"
    );
    mgmt.execute(&format!("DROP DATABASE \"{name}\""))
        .expect("fixture cleanup");
}

fn a_taken_copy_name_is_left_alone_and_another_is_drawn(s: &server::Server) {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let (template, ready) = build(s, &db);
    assert!(ready.expect("the sealed template").built_ms.is_none());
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
    let first = copies::create(&mut mgmt, &target, &template, &db.schemas, &planned);
    assert_eq!(first.expect("no error"), copy::Created::Taken);
    planned.name = ident::copy_name(run, &"b".repeat(ident::SUFFIX_LEN));
    let second = copies::create(&mut mgmt, &target, &template, &db.schemas, &planned);
    assert_eq!(second.expect("no error"), copy::Created::Made);
    let made = planned;
    let rows = Conn::connect(&s.target(0, &taken))
        .and_then(|mut c| c.query("SELECT count(*) FROM pg_tables WHERE tablename = 'kept'"))
        .expect("the taken database is still there");
    assert_eq!(rows[0][0].as_deref(), Some("1"), "its data is untouched");
    copy::drop_copy(&mut mgmt, &made).expect("dropped");
    mgmt.execute(&format!(
        "DROP DATABASE {}",
        fastgate_db::wire::ident(&taken)
    ))
    .unwrap();
}

fn a_case_signs_in_as_its_own_role_and_reaches_only_its_copy(s: &server::Server) {
    let root = project();
    let db = database(root.path(), "clean", &["test_one", "test_two"]);
    let (template, ready) = build(s, &db);
    assert!(ready.expect("the sealed template").built_ms.is_none());
    let port = s.record.shards[0].port;
    let mut mgmt = Conn::connect(&s.target(0, ident::MANAGEMENT_DB)).expect("signs in");
    let make = |mgmt: &mut Conn| {
        copies::make(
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
        fastgate_db::roles::lost(&mut mgmt).expect("listed"),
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
        Ok("beside") => {
            let input = std::env::var("FG_INPUT").expect("input");
            let root = Path::new(&input).ancestors().nth(2).expect("its project");
            std::fs::write(root.join("beside"), "").expect("written");
            format!("CREATE TABLE {s}.t (id int);")
        }
        Ok("edits-reverted") => {
            let input = std::env::var("FG_INPUT").expect("input");
            let original = std::fs::read(&input).unwrap();
            std::fs::write(&input, "temporary migration").unwrap();
            std::fs::write(&input, original).unwrap();
            format!("CREATE TABLE {s}.t (id int);")
        }
        Ok("superuser") => format!(
            "CREATE EXTENSION IF NOT EXISTS pageinspect SCHEMA public;
             CREATE EXTENSION IF NOT EXISTS postgres_fdw SCHEMA public;
             CREATE TABLE {s}.t (id int);
             CREATE TABLE public.shared (id int);
             CREATE FUNCTION public.ddl_seen() RETURNS event_trigger LANGUAGE plpgsql AS $$ BEGIN END $$;
             CREATE EVENT TRIGGER ddl_seen ON ddl_command_end EXECUTE FUNCTION public.ddl_seen();"
        ),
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
