//! The PostgreSQL service of the skill's templates, with a real server in Docker: here as
//! `fastgate run` uses it, and in `words` each word of its script by itself. Docker is required, and
//! a test fails without it. Docker fetches the image that the script names by itself.

use crate::common::{LIGHT_JOBS, assert_reused, commit, fixture, stderr, write};
use fastgate_base::test_wait::until;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

mod words;

/// Each test finds the first data in its copy, whoever else runs, and spoils it.
const TESTS: &str = r#"use std::{fs, path::PathBuf, process::Command};

fn log(name: &str) -> PathBuf {
    PathBuf::from(std::env::var("LOG").unwrap()).join(name)
}

fn docker(args: &[&str]) -> (bool, String) {
    let out = Command::new("docker").arg("exec").args(args).output().unwrap();
    let said = [out.stdout, out.stderr].map(|text| String::from_utf8(text).unwrap());
    (out.status.success(), said.concat().trim().to_owned())
}

fn spoils() {
    let [server, url] = ["DB_NAME", "DATABASE_URL"].map(|name| std::env::var(name).unwrap());
    let (login, rest) = url.split_once("@127.0.0.1:").unwrap();
    let copy = rest.split_once('/').unwrap().1;
    fs::write(log("seen").join(copy), &server).unwrap();
    while log("hold").exists() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    if log("hungry").exists() {
        assert!(!docker(&[&server, "tail", "/dev/zero"]).0);
    }
    // Inside its container the server has its own port.
    let inside = format!("{login}@127.0.0.1/{copy}");
    let change = "DELETE FROM orders WHERE id = 1 RETURNING (SELECT count(*) FROM orders)";
    let said = docker(&[&server, "psql", "-XAtq", &inside, "-c", change]);
    assert_eq!(said, (true, "2".to_owned()));
}

#[test]
fn one() { spoils() }
#[test]
fn two() { spoils() }
"#;

const BOUNDARY: &str = "\
paths: [Cargo.toml, Cargo.lock, src/**, tests/**]
language: rust
test:
  store:
    env: { LOG: 'ROOT' }
    resources:
      - database.postgres: { refresh: each-test }
";

/// A service's commands see no variable of the shell that the project does not name.
const SETTINGS: &str = "checks: { variables: { keep: [DOCKER_HOST] } }\n";
const HOME: &str = "reserve: { disk-floor: 0KiB }\nresources: { container-memory: 512MiB }\n";
const PACKAGE: &str = "[package]\nname = 'shop'\nversion = '0.1.0'\nedition = '2024'\n";
const ORDERS: &str = "CREATE TABLE orders (id int);\nINSERT INTO orders VALUES (1), (2);\n";

/// A file of the skill's templates.
pub(super) fn template(name: &str) -> String {
    let templates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/templates");
    fs::read_to_string(templates.join(name)).unwrap()
}

/// The Docker of this user. A sample runs with a home of its own, where the docker CLI would find
/// no context.
pub(super) fn docker_host() -> String {
    if let Some(host) = std::env::var_os("DOCKER_HOST") {
        return host.to_string_lossy().into_owned();
    }
    let format = "{{.Endpoints.docker.Host}}";
    let mut context = Command::new("docker");
    text(&run(
        context.args(["context", "inspect", "--format", format])
    ))
}

/// Fetches the image of the skill's database unless it is here. fastgate keeps no pass of a check
/// whose image it can't identify at the start.
pub(super) fn fetch_image() {
    let mut inspect = Command::new("docker");
    let known = inspect.args(["image", "inspect", "postgres:19.0"]).output();
    if !known.unwrap().status.success() {
        docker(&["pull", "--quiet", "postgres:19.0"]);
    }
}

#[track_caller]
fn run(command: &mut Command) -> Output {
    let out = command.output().unwrap();
    assert!(out.status.success(), "{command:?}: {}", stderr(&out));
    out
}

fn text(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn docker(args: &[&str]) -> String {
    text(&run(Command::new("docker").args(args)))
}

#[track_caller]
fn runs(server: &str) -> bool {
    docker(&["inspect", "--format", "{{.State.Running}}", server]) == "true"
}

/// A Rust project whose tests take the service as the skill ships it.
struct Shop {
    dir: tempfile::TempDir,
    home: tempfile::TempDir,
    runtime: tempfile::TempDir,
    log: tempfile::TempDir,
    host: String,
}

impl Drop for Shop {
    fn drop(&mut self) {
        let _ = self.command(&["resources", "gc"]).output();
        for server in self.servers() {
            let _ = Command::new("docker")
                .args(["rm", "--force", "--volumes", &server])
                .output();
        }
    }
}

impl Shop {
    fn new() -> Self {
        let shop = Self {
            dir: tempfile::tempdir().unwrap(),
            home: tempfile::tempdir().unwrap(),
            runtime: fixture::runtime(),
            log: tempfile::tempdir().unwrap(),
            host: docker_host(),
        };
        fs::create_dir(shop.log("seen")).unwrap();
        write(shop.home.path(), "fastgate.yaml", HOME);
        let root = shop.dir.path();
        let service = template("resources/database.yaml");
        // The tests ask through the server's own container.
        let export = "export: [DATABASE_URL, ADMIN_URL]";
        assert_eq!(service.matches(export).count(), 1);
        let service = service.replace(export, "export: [DATABASE_URL, ADMIN_URL, DB_NAME]");
        let boundary = BOUNDARY.replace("ROOT", shop.log.path().to_str().unwrap());
        for (name, text) in [
            (".fastgate/fastgate.yaml", SETTINGS),
            (".fastgate/boundaries/api.yaml", &boundary),
            (".fastgate/resources/database.yaml", &service),
            (".fastgate/scripts/pg.sh", &template("scripts/pg.sh")),
            ("migrations/1_orders.sql", ORDERS),
            ("Cargo.toml", PACKAGE),
            ("src/lib.rs", ""),
            ("tests/orders.rs", TESTS),
            (".gitignore", "/target\n"),
        ] {
            write(root, name, text);
        }
        fixture::lock(root, "shop");
        fastgate_base::test_git::git(root, &["init", "-q"]);
        commit(root, "a shop with a database");
        shop
    }

    fn log(&self, name: &str) -> PathBuf {
        self.log.path().join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let (root, home) = (self.dir.path(), self.home.path());
        let mut command = fixture::command_in(root, home, self.runtime.path());
        // Room for a compiler job, both tests and a server. The next two are what a developer's own
        // shell may say of another server.
        command
            .env(LIGHT_JOBS.0, "4096")
            .env("PGHOSTADDR", "192.0.2.1")
            .env("PGSERVICE", "mine")
            .env("DOCKER_HOST", &self.host)
            .args(args);
        command
    }

    /// The document of `fastgate run`, with whether it was green.
    fn run(&self, more: &[&str]) -> (Value, bool) {
        let mut command = self.command(&["run", "api.store", "--json"]);
        let out = command.args(more).output().unwrap();
        let doc = serde_json::from_slice(&out.stdout);
        let doc = doc.unwrap_or_else(|why| panic!("{why}: {}", stderr(&out)));
        (doc, out.status.success())
    }

    #[track_caller]
    fn green(&self, more: &[&str]) -> Value {
        let (doc, green) = self.run(more);
        assert!(green, "{doc:#}");
        doc
    }

    /// The copies that the tests got so far.
    fn seen(&self) -> usize {
        fs::read_dir(self.log("seen")).unwrap().count()
    }

    /// The servers that the tests met, and every one of them that is still there.
    fn servers(&self) -> BTreeSet<String> {
        let files = fs::read_dir(self.log("seen")).unwrap();
        let names = files.map(|file| fs::read_to_string(file.unwrap().path()).unwrap());
        let all = docker(&["ps", "--all", "--format", "{{.Names}}"]);
        let all: BTreeSet<_> = all.lines().collect();
        names.filter(|name| all.contains(name.as_str())).collect()
    }

    #[track_caller]
    fn no_copy_is_left(&self) {
        let left = "SELECT datname FROM pg_database WHERE datname LIKE 'copy%'";
        for server in self.servers().iter().filter(|server| runs(server)) {
            assert_eq!(words::admin(server, left), "");
        }
    }
}

#[test]
fn each_test_has_a_copy_and_a_server_stays_until_a_migration_changes() {
    let shop = Shop::new();
    shop.green(&[]);
    assert_eq!((shop.seen(), shop.servers().len()), (2, 1));
    shop.no_copy_is_left();
    let server = shop.servers().pop_first().unwrap();
    // It is held to what fastgate keeps free for it.
    let limit = docker(&["inspect", "--format", "{{.HostConfig.Memory}}", &server]);
    assert_eq!(limit, (512 << 20).to_string());

    // The script runs what it is given, so nobody can name all that it starts. The service says
    // what it reads, so an edit elsewhere leaves its passes and its server alone.
    write(shop.dir.path(), "docs/plan.sh", "echo later\n");
    assert_reused(&shop.green(&[]), &["api.store"]);
    assert_eq!(shop.seen(), 2, "a pass answers for the tests");
    shop.green(&["--no-cache"]);
    assert_eq!((shop.seen(), shop.servers().len()), (4, 1));

    write(
        shop.dir.path(),
        "migrations/2_more.sql",
        "CREATE TABLE more ();",
    );
    shop.green(&[]);
    assert_eq!((shop.seen(), shop.servers().len()), (6, 2));
    run(&mut shop.command(&["resources", "gc"]));
    assert_eq!(shop.servers(), BTreeSet::new());
}

#[test]
fn the_run_after_a_killed_one_ends_what_was_left() {
    let shop = Shop::new();
    fs::write(shop.log("hold"), "").unwrap();
    let mut killed = shop.command(&["run", "api.store"]);
    let killed = killed.stdout(Stdio::null()).stderr(Stdio::null());
    let mut killed = killed.spawn().unwrap();
    until("both tests hold a copy", || {
        assert!(killed.try_wait().unwrap().is_none(), "the run ended early");
        shop.seen() == 2
    });
    killed.kill().unwrap();
    killed.wait().unwrap();
    fs::remove_file(shop.log("hold")).unwrap();

    shop.green(&[]);
    assert_eq!((shop.seen(), shop.servers().len()), (4, 1));
    shop.no_copy_is_left();
    run(&mut shop.command(&["resources", "gc"]));
    assert_eq!(shop.servers(), BTreeSet::new());
}

/// Linux ends one process of the server, and PostgreSQL starts anew.
#[test]
fn a_server_without_memory_is_named_and_leaves_no_pass() {
    let shop = Shop::new();
    fs::write(shop.log("hungry"), "").unwrap();
    let (doc, green) = shop.run(&[]);
    assert!(!green, "{doc:#}");
    let told = doc.to_string();
    assert!(told.contains("killed for memory"), "{doc:#}");
    assert!(told.contains("The next start gets 1.0 GiB"), "{doc:#}");
    let first = shop.servers();
    fs::remove_file(shop.log("hungry")).unwrap();
    // A program inside the container outlives the test that started it, and would eat the next run's
    // memory too.
    until("no program eats memory any more", || {
        let eats = |server: &String| {
            let out = Command::new("docker")
                .args(["top", server])
                .output()
                .unwrap();
            if out.status.success() {
                return String::from_utf8_lossy(&out.stdout).contains("/dev/zero");
            }
            assert!(!runs(server), "docker top {server}: {}", stderr(&out));
            false
        };
        !shop.servers().iter().any(eats)
    });
    let before = shop.seen();
    shop.green(&[]);
    assert_eq!(shop.seen(), before + 2);
    let after = shop.servers();
    let next: Vec<_> = after.difference(&first).collect();
    assert_eq!(next.len(), 1, "started a bigger server: {after:?}");
    let limit = docker(&["inspect", "--format", "{{.HostConfig.Memory}}", next[0]]);
    assert_eq!(limit, (1 << 30).to_string());
    // The first server can stay down after the kill. The bigger one has to answer.
    assert!(runs(next[0]), "the bigger server stopped");
    shop.no_copy_is_left();
}
