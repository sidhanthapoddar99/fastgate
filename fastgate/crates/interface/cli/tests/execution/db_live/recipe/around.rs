//! A project's own commands around a clone, and a runner with its own workers.

use super::*;

/// A project's own commands around a clone: one before its schemas are renamed, one after, and one
/// before it is dropped, each with the clone's address. The last must not wait on a transaction the
/// test left prepared. A command that names the cases it is for skips every other case.
#[test]
fn a_projects_commands_run_around_the_clone_with_its_address() {
    let server = Generation::sealed("app_a app_b", "CREATE TABLE orders (id int)");
    let log = server.dir.path().join("log");
    let log = log.to_str().unwrap();
    let hook = |args: &[&str]| {
        let mut command = server.copy_command(1, args);
        command.env("LOG", log).env("FASTGATE_CASE", "http::list");
        command
    };
    let note = r#"echo "$1 $DATABASE_URL $OTHER" >> "$LOG""#;
    let schema = "OTHER={schema:1} {database}";

    run(&mut hook(&["with", "sh", "-c", note, "sh", "too-early"]));
    run(&mut hook(&["clone"]));
    run(&mut hook(&[
        "with",
        schema,
        "sh",
        "-c",
        note,
        "sh",
        "planned {schema}",
    ]));
    let names = "SELECT string_agg(nspname, ' ' ORDER BY nspname) FROM pg_namespace
        WHERE nspname LIKE 'app%' OR nspname LIKE 'test%'";
    let name = format!("copy_{}-c1", server.id);
    let schemas = |sql: &str| {
        text(&run(Command::new("docker").args([
            "exec",
            &server.container(),
            "psql",
            "-XAtqU",
            "postgres",
            "-c",
            sql,
            &name,
        ])))
    };
    assert_eq!(schemas(names), "app_a app_b");
    run(&mut hook(&["open"]));
    assert!(!schemas(names).contains("app"));
    run(hook(&["with", "sh", "-c", note, "sh", "other"]).env("CASES", "ws::* http::get"));
    // A hook that is not run because nobody named the test would go unseen.
    let mut unnamed = hook(&["with", "sh", "-c", note, "sh", "unnamed"]);
    let said = refused(unnamed.env("CASES", "http::*").env_remove("FASTGATE_CASE"));
    assert!(said.contains("CASES"), "{said}");
    run(hook(&["with", "sh", "-c", note, "sh", "after"]).env("CASES", "ws::* http::*"));

    let url = exports(&server.output(1))["DATABASE_URL"].clone();
    let lock = "BEGIN; LOCK orders; PREPARE TRANSACTION 'left'";
    server.query(&url, lock).unwrap();
    run(&mut hook(&["settle"]));
    server.query(&url, "INSERT INTO orders VALUES (1)").unwrap();
    run(&mut hook(&["with", "sh", "-c", note, "sh", "before-drop"]));
    run(&mut hook(&["drop"]));

    let seen = std::fs::read_to_string(log).unwrap();
    let lines: Vec<&str> = seen.lines().collect();
    let first = url.rsplit_once("%3D").unwrap().1;
    assert_eq!(lines.len(), 3, "{seen}");
    assert!(lines[0].starts_with(&format!("planned {first} {url} test_")));
    assert!(lines[0].ends_with(&name), "{seen}");
    assert_eq!(lines[1].trim_end(), format!("after {url}"));
    assert_eq!(lines[2].trim_end(), format!("before-drop {url}"));
}

/// A runner with its own workers gets one private server for each, whose login may create
/// databases and hold all but one of its connections. The runner's login may not create any.
#[test]
fn a_batch_gives_each_worker_a_server_and_the_runner_every_address() {
    let batch = Generation::new("app_a");
    let image = text(&run(
        Command::new("docker").args(["image", "inspect", "--format", "{{.Id}}", IMAGE])
    ));
    let own = |n: u32, args: &[&str]| {
        let mut command = batch.copy_command(n, args);
        command
            .env_remove("FASTGATE_PREPARED")
            .env("MEMORY", "256m")
            .env("CREATEDB", "workers")
            .env("FASTGATE_COPIES", "2")
            .env("FASTGATE_COPY", n.to_string())
            .env("FASTGATE_MANIFEST", batch.dir.path().join("manifest"));
        command
    };
    let make = r#"docker exec "$1" psql -Xq -v ON_ERROR_STOP=1 "$2" -c 'CREATE TABLE t (i int)'"#;
    let mut manifest = Vec::new();
    for n in 0..2 {
        run(&mut own(n, &["server", &image]));
        // The address inside the container has the server's own port.
        let inside = r#"set -- "$1" "$(echo "$2" | sed 's/127.0.0.1:[0-9]*/127.0.0.1:5432/')"; "#;
        let script = format!("{inside}{make}");
        run(&mut own(
            n,
            &["each", "sh", "-c", &script, "sh", "{container}", "{url}"],
        ));
        run(&mut own(n, &["seal"]));
        run(&mut own(n, &["copy"]));
        manifest.push(exports(&batch.output(n)));
        std::fs::remove_file(batch.output(n)).unwrap();
    }
    let told = serde_json::to_string(&manifest).unwrap();
    std::fs::write(batch.dir.path().join("manifest"), told).unwrap();
    for n in 0..2 {
        run(&mut own(n, &["workers", "WORKER_URLS"]));
    }
    assert!(!batch.output(0).exists(), "only the last copy answers");
    let all = exports(&batch.output(1));
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(all["DATABASE_URL"], manifest[0]["DATABASE_URL"]);
    assert_eq!(all["WORKER_URLS"], manifest[1]["DATABASE_URL"]);
    assert_ne!(manifest[0]["PGPORT"], manifest[1]["PGPORT"]);
    // Some clients follow PGDATABASE past their own URL, away from a database the worker created.
    let named = manifest.iter().map(|copy| copy.contains_key("PGDATABASE"));
    assert_eq!(named.collect::<Vec<_>>(), [true, false]);

    let container = |n: u32| {
        let state = batch.private(&format!("{}-c{n}", batch.id)).join("server");
        let state = std::fs::read_to_string(state).unwrap();
        state.lines().next().unwrap().to_owned()
    };
    let inside = regex::Regex::new(r"127\.0\.0\.1:\d+")
        .unwrap()
        .replace(&all["WORKER_URLS"], "127.0.0.1:5432")
        .into_owned();
    let logins: Vec<String> = (0..2)
        .map(|n| {
            let ask = "SELECT rolcreatedb, rolconnlimit = current_setting('max_connections')::int
                - current_setting('superuser_reserved_connections')::int
                - current_setting('reserved_connections')::int - 1 FROM pg_roles WHERE rolname LIKE 'copy%'";
            let args = ["exec", &container(n), "psql", "-XAtU", "postgres", "-c", ask];
            text(&run(Command::new("docker").args(args)))
        })
        .collect();
    assert_eq!(
        logins,
        ["f|t", "t|t"],
        "the runner's login, then the worker's"
    );
    let sql = ["INSERT INTO t VALUES (1)", "CREATE DATABASE shop_gw0"];
    for sql in sql {
        run(Command::new("docker").args(["exec", &container(1), "psql", &inside, "-c", sql]));
    }
    // PostgreSQL's own cleanup may work in a database the worker made, and belongs to none of its
    // roles. The worker can still drop the database, as pytest suites do when a worker ends.
    let of = container(1);
    let admin = |sql: &str| {
        let args = ["exec", &of, "psql", "-XAtU", "postgres", "-c", sql];
        text(&run(Command::new("docker").args(args)))
    };
    admin("CREATE ROLE stranger LOGIN");
    let stay = [
        "exec", "-d", &of, "psql", "-U", "stranger", "shop_gw0", "-c",
    ];
    run(Command::new("docker")
        .args(stay)
        .arg("SELECT pg_sleep(600)"));
    let seen = "DO $$ BEGIN FOR i IN 1..600 LOOP
        PERFORM pg_stat_clear_snapshot();
        IF EXISTS (SELECT FROM pg_stat_activity WHERE usename = 'stranger') THEN RETURN; END IF;
        PERFORM pg_sleep(0.05); END LOOP; RAISE 'nobody came'; END $$";
    admin(seen);
    let drop = "DROP DATABASE shop_gw0 WITH (FORCE)";
    run(Command::new("docker").args(["exec", &of, "psql", &inside, "-c", drop]));
    for n in 0..2 {
        run(&mut own(n, &["release"]));
        let id = format!("id={}", container(n));
        let left = Command::new("docker")
            .args(["ps", "-aq", "--filter", &id])
            .output();
        assert!(left.unwrap().stdout.is_empty());
    }
}
