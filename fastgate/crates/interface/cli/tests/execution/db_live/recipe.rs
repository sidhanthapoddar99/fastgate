//! The skill's PostgreSQL recipe on a real server. Each test runs the recipe's commands in the
//! order a resource's lifecycle does: the server and its template once, then copies, then the
//! release.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const IMAGE: &str = "postgres:19.0-alpine";

/// One prepared server, removed with the recipe's own `release` even when a test fails.
struct Generation {
    dir: tempfile::TempDir,
    id: String,
    schemas: &'static str,
}

impl Drop for Generation {
    fn drop(&mut self) {
        let _ = self.shared(&["release"]).output();
        // A batch's servers belong to its copies.
        for n in 0..2 {
            let mut own = self.copy_command(n, &["release"]);
            let _ = own.env_remove("FASTGATE_PREPARED").output();
        }
    }
}

impl Generation {
    fn new(schemas: &'static str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("prepared")).unwrap();
        let id = format!("recipe-{}", fastgate_base::RunId::generate());
        Self { dir, id, schemas }
    }

    /// A started server, before its template is sealed.
    fn started(schemas: &'static str, idle: u32) -> Self {
        let generation = Self::new(schemas);
        let image = text(&run(
            Command::new("docker").args(["image", "inspect", "--format", "{{.Id}}", IMAGE])
        ));
        let settings = ["-c", "max_prepared_transactions=4"];
        let mut server = generation.shared(&[&["server", image.as_str()], &settings[..]].concat());
        run(server.env("IDLE", idle.to_string()).env("MEMORY", "512m"));
        generation
    }

    /// A server whose template `build` filled.
    fn sealed(schemas: &'static str, build: &str) -> Self {
        let generation = Self::started(schemas, 1800);
        generation.migrate(build);
        run(&mut generation.shared(&["seal"]));
        generation
    }

    fn command(&self, args: &[&str], id: &str, output: &Path) -> Command {
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../../plugins/fastgate/skills/fastgate/recipes/postgres.sh");
        let mut command = Command::new("sh");
        command
            .arg(script)
            .args(args)
            .env("SCHEMAS", self.schemas)
            .env("FASTGATE_PREPARED", self.dir.path().join("prepared"))
            .env("FASTGATE_ID", id)
            .env("FASTGATE_DIR", self.private(id))
            .env("FASTGATE_ENV", output);
        command
    }

    /// The private folder of the copy or the server `id`.
    fn private(&self, id: &str) -> PathBuf {
        let dir = self.dir.path().join(id);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A command of the shared level.
    fn shared(&self, args: &[&str]) -> Command {
        self.command(args, &self.id, &self.dir.path().join("shared.env"))
    }

    /// A command of the copy `n`.
    fn copy_command(&self, n: u32, args: &[&str]) -> Command {
        let id = format!("{}-c{n}", self.id);
        let mut command = self.command(args, &id, &self.output(n));
        command.env("FASTGATE_COPY", "0");
        command
    }

    fn output(&self, n: u32) -> PathBuf {
        self.dir.path().join(format!("copy{n}.env"))
    }

    fn copy(&self, n: u32, names: &[&str]) -> BTreeMap<String, String> {
        run(&mut self.copy_command(n, &[&["copy"], names].concat()));
        exports(&self.output(n))
    }

    fn container(&self) -> String {
        let state = std::fs::read_to_string(self.dir.path().join("prepared/server")).unwrap();
        state.lines().next().unwrap().to_owned()
    }

    fn migrate(&self, sql: &str) {
        let url = &exports(&self.dir.path().join("shared.env"))["DATABASE_URL"];
        assert_eq!(self.query(url, sql).unwrap(), "");
    }

    /// `sql` signed in with `url`, over TCP as a test connects, from inside the container.
    fn query(&self, url: &str, sql: &str) -> Result<String, String> {
        let (user, rest) = url.split_once("@127.0.0.1:").unwrap();
        let (_, database) = rest.split_once('/').unwrap();
        let inside = format!("{user}@127.0.0.1:5432/{database}");
        let out = Command::new("docker")
            .args(["exec", &self.container(), "psql", "-XAtq"])
            .args(["-v", "ON_ERROR_STOP=1", "-c", sql, &inside])
            .output()
            .unwrap();
        match out.status.success() {
            true => Ok(text(&out)),
            false => Err(String::from_utf8_lossy(&out.stderr).into_owned()),
        }
    }

    fn admin(&self, sql: &str) -> String {
        text(&run(Command::new("docker").args([
            "exec",
            &self.container(),
            "psql",
            "-XAtqU",
            "postgres",
            "-c",
            sql,
        ])))
    }

    fn containers(&self) -> String {
        let label = format!("label=fastgate.resource={}", self.id);
        text(&run(
            Command::new("docker").args(["ps", "-aq", "--filter", &label])
        ))
    }
}

fn run(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{:?}: {errors}", command.get_args());
    out
}

fn refused(command: &mut Command) -> String {
    let out = command.output().unwrap();
    assert!(!out.status.success(), "{:?} passed", command.get_args());
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn exports(path: &Path) -> BTreeMap<String, String> {
    let lines = std::fs::read_to_string(path).unwrap();
    lines
        .lines()
        .map(|line| line.split_once('=').unwrap())
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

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

/// A drop ends what the test left behind, a prepared transaction and an open connection included,
/// and may run again after an interruption.
#[test]
fn a_drop_ends_what_the_test_left_and_may_repeat() {
    let server = Generation::sealed("", "CREATE TABLE orders (id int)");
    let url = &server.copy(1, &[])["DATABASE_URL"];
    let left = "BEGIN; INSERT INTO orders VALUES (1); PREPARE TRANSACTION 'left'";
    server.query(url, left).unwrap();
    let (_, database) = url.rsplit_once('/').unwrap();
    let mut open = Command::new("docker")
        .args(["exec", &server.container(), "psql", "-U", "postgres"])
        .args(["-c", "SELECT pg_sleep(60)", database])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..2 {
        run(&mut server.copy_command(1, &["drop"]));
        let left = "SELECT count(*) FROM pg_database WHERE datname LIKE 'copy%'
            UNION ALL SELECT count(*) FROM pg_roles WHERE rolname LIKE 'copy%'
            UNION ALL SELECT count(*) FROM pg_prepared_xacts";
        assert_eq!(server.admin(left), "0\n0\n0");
    }
    assert!(!open.wait().unwrap().success(), "the open session ended");
    // A copy that was never made has nothing to drop.
    run(&mut server.copy_command(2, &["drop"]));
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

/// A server that is gone is no error to clean up after, and a kept one that is gone is not ready.
/// A create whose answer was lost is found by its label.
#[test]
fn a_server_that_is_gone_is_released_and_never_ready() {
    let server = Generation::sealed("", "CREATE TABLE orders (id int)");
    run(&mut server.shared(&["ready"]));
    server.copy(1, &[]);
    let state = server.dir.path().join("prepared/server");
    let known = std::fs::read(&state).unwrap();
    std::fs::remove_file(&state).unwrap();
    for _ in 0..2 {
        run(&mut server.shared(&["release"]));
        assert_eq!(server.containers(), "");
    }
    std::fs::write(&state, known).unwrap();
    refused(&mut server.shared(&["ready"]));
    refused(&mut server.copy_command(2, &["copy"]));
    run(&mut server.copy_command(1, &["drop"]));
}

/// The server stops itself after its idle time, so a deleted home leaves nothing running. A copy
/// keeps it, however long its test stays quiet.
#[test]
fn an_unused_server_stops_itself_and_a_copy_keeps_it() {
    let server = Generation::started("", 3);
    run(&mut server.shared(&["seal"]));
    server.copy(1, &[]);
    std::thread::sleep(Duration::from_secs(8));
    assert_ne!(server.containers(), "", "a copy keeps its server");
    run(&mut server.copy_command(1, &["drop"]));
    let deadline = Instant::now() + Duration::from_secs(30);
    while !server.containers().is_empty() {
        assert!(Instant::now() < deadline, "the idle server still runs");
        std::thread::sleep(Duration::from_millis(200));
    }
}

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
/// databases, and every address at once.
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
            .env("CREATEDB", "1")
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
    let text = serde_json::to_string(&manifest).unwrap();
    std::fs::write(batch.dir.path().join("manifest"), text).unwrap();
    for n in 0..2 {
        run(&mut own(n, &["workers", "WORKER_URLS"]));
    }
    assert!(!batch.output(0).exists(), "only the last copy answers");
    let all = exports(&batch.output(1));
    assert_eq!(all.len(), 2, "{all:?}");
    assert_eq!(all["DATABASE_URL"], manifest[0]["DATABASE_URL"]);
    assert_eq!(all["WORKER_URLS"], manifest[1]["DATABASE_URL"]);
    assert_ne!(manifest[0]["PGPORT"], manifest[1]["PGPORT"]);

    let container = |n: u32| {
        let state = batch.private(&format!("{}-c{n}", batch.id)).join("server");
        let state = std::fs::read_to_string(state).unwrap();
        state.lines().next().unwrap().to_owned()
    };
    let inside = regex::Regex::new(r"127\.0\.0\.1:\d+")
        .unwrap()
        .replace(&all["WORKER_URLS"], "127.0.0.1:5432")
        .into_owned();
    let sql = ["INSERT INTO t VALUES (1)", "CREATE DATABASE shop_gw0"];
    for sql in sql {
        run(Command::new("docker").args(["exec", &container(1), "psql", &inside, "-c", sql]));
    }
    for n in 0..2 {
        run(&mut own(n, &["release"]));
        let id = format!("id={}", container(n));
        let left = Command::new("docker")
            .args(["ps", "-aq", "--filter", &id])
            .output();
        assert!(left.unwrap().stdout.is_empty());
    }
}

/// Without an answer from Docker nothing is known to be clean, so a cleanup fails.
#[test]
fn a_cleanup_without_an_answer_from_docker_fails() {
    let server = Generation::sealed("", "CREATE TABLE orders (id int)");
    server.copy(1, &[]);
    let nowhere = "unix:///nonexistent/docker.sock";
    refused(
        server
            .copy_command(1, &["drop"])
            .env("DOCKER_HOST", nowhere),
    );
    refused(server.shared(&["release"]).env("DOCKER_HOST", nowhere));
    run(&mut server.copy_command(1, &["drop"]));
}
