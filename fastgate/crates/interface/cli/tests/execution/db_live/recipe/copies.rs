//! What a copy holds, and what it is kept from.

use super::*;

const ORDERS: &str = "CREATE EXTENSION pg_trgm;
    CREATE TABLE orders (id int PRIMARY KEY);
    INSERT INTO orders VALUES (1);
    CREATE FUNCTION total() RETURNS bigint LANGUAGE sql SET search_path = app_a, pg_catalog
      AS 'SELECT count(*) FROM orders';";

/// A copy holds the template's rows, functions and extension under its own schema names. Its test
/// may change what the migration made, and neither reaches nor sees another copy.
#[test]
fn a_copy_is_complete_and_private() {
    let server = Generation::sealed("app_a app_b", ORDERS);
    let one = server.copy(1, &["APP_DB={url}", "BOTH={urls}", "SECOND={schema:1}"]);
    let two = server.copy(2, &[]);
    let (url, other) = (&one["DATABASE_URL"], &two["DATABASE_URL"]);

    assert_eq!(&one["APP_DB"], url);
    assert_eq!(one["BOTH"].split(' ').next(), Some(url.as_str()));
    assert!(one["BOTH"].ends_with(&one["SECOND"]), "{:?}", one["BOTH"]);
    assert_ne!(one["PGOPTIONS"], two["PGOPTIONS"]);

    let change = "INSERT INTO orders VALUES (2); ALTER TABLE orders ADD note text; SELECT total()";
    assert_eq!(server.query(url, change).unwrap(), "2");
    assert_eq!(server.query(url, "SELECT 'cat' % 'cat'").unwrap(), "t");
    assert_eq!(server.query(other, "SELECT total()").unwrap(), "1");

    let foreign = other.replace(&two["PGDATABASE"], &one["PGDATABASE"]);
    let foreign = foreign.replacen(&one["PGDATABASE"], &two["PGUSER"], 1);
    let denied = server.query(&foreign, "SELECT 1").unwrap_err();
    assert!(
        denied.contains("permission denied for database"),
        "{denied}"
    );
    let seed = other.replace(&format!("/{}", two["PGDATABASE"]), "/seed");
    assert!(server.query(&seed, "SELECT 1").is_err());
}

/// Text that holds a schema's old name would point at nothing in a copy, so the template is
/// refused before a test meets it.
#[test]
fn a_template_that_names_its_schema_as_text_is_refused() {
    let server = Generation::started("app_a", 1800);
    server.migrate(
        "CREATE TABLE paths (name text); INSERT INTO paths VALUES ('app_a.paths');
         CREATE TABLE app_a_like (i int)",
    );
    let error = refused(&mut server.shared(&["seal"]));
    assert!(error.contains("names its schema app_a as text"), "{error}");
    assert!(error.contains("app_a.paths"), "{error}");
}

/// With a `psql` on this machine the SQL goes through it, and the variables of a developer's own
/// server do not lead it elsewhere.
#[test]
fn a_copy_uses_this_machines_psql() {
    let server = Generation::sealed("app_a", "CREATE TABLE orders (id int)");
    let bin = server.dir.path().join("bin");
    let log = server.dir.path().join("calls");
    std::fs::create_dir(&bin).unwrap();
    // With no `#!` it runs all the same, and no machine takes it for a script to pass by.
    let client = format!(
        "echo call >> '{}'\nexec docker run --rm -i --network host --entrypoint psql \\\n  \
         -e PGPASSWORD -e PGAPPNAME -e PGOPTIONS -e PGSERVICE -e PGHOSTADDR {IMAGE} \"$@\"\n",
        log.display()
    );
    let psql = bin.join("psql");
    std::fs::write(&psql, client).unwrap();
    run(Command::new("chmod").arg("+x").arg(&psql));
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let through = |args: &[&str]| {
        let mut command = server.copy_command(1, args);
        command
            .env("PATH", &path)
            .env("PGHOSTADDR", "192.0.2.1")
            .env("PGSERVICE", "dev")
            .env("PGOPTIONS", "-c search_path=nowhere");
        run(&mut command);
    };
    through(&["copy"]);
    let url = &exports(&server.output(1))["DATABASE_URL"];
    assert_eq!(
        server.query(url, "SELECT count(*) FROM orders").unwrap(),
        "0"
    );
    through(&["drop"]);
    let left = "SELECT count(*) FROM pg_roles WHERE rolname LIKE 'copy%'";
    assert_eq!(server.admin(left), "0");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "call\ncall\n");
}

/// With no schemas of its own a template keeps everything in `public`, and there too a test may
/// create what it likes. It still cannot enter the databases that every server has.
#[test]
fn a_copy_owns_its_database_and_enters_no_other() {
    let server = Generation::sealed("", "CREATE TABLE orders (id int)");
    let one = server.copy(1, &[]);
    let url = &one["DATABASE_URL"];
    let change =
        "CREATE TABLE scratch (id int); CREATE SCHEMA own; ALTER TABLE orders ADD note text;
        SELECT rolcreatedb OR rolsuper FROM pg_roles WHERE rolname = current_user";
    assert_eq!(server.query(url, change).unwrap(), "f");
    for other in ["postgres", "template1", "seed"] {
        let at = url.replace(&format!("/{}", one["PGDATABASE"]), &format!("/{other}"));
        let at = at.replacen(&format!("//{other}:"), &format!("//{}:", one["PGUSER"]), 1);
        assert!(server.query(&at, "SELECT 1").is_err(), "entered {other}");
    }
}

/// A template that lists a schema every database has already, or whose name would match other
/// text as a pattern, is told so at once.
#[test]
fn a_reserved_schema_name_is_refused_before_a_server_starts() {
    for name in ["public", "pg_own", "information_schema", "app.a"] {
        let server = Generation::new(name);
        let error = refused(&mut server.shared(&["server", IMAGE]));
        assert!(error.contains(name), "{error}");
        assert_eq!(server.containers(), "");
    }
}

/// A name that the copy sets anyway may be given its own text, and then it stands there once.
#[test]
fn a_projects_own_value_takes_the_place_of_the_copys() {
    let server = Generation::sealed("app_a", "CREATE TABLE orders (id int)");
    let own = [
        "DATABASE_URL={base-url}",
        "PGOPTIONS=-c lock_timeout=5s",
        "APP={url}",
    ];
    let one = server.copy(1, &own);
    assert!(!one["DATABASE_URL"].contains("search_path"), "{one:?}");
    assert_eq!(one["PGOPTIONS"], "-c lock_timeout=5s");
    assert!(one["APP"].starts_with(&one["DATABASE_URL"]), "{one:?}");
    assert_eq!(one.len(), 8, "{one:?}");
}
