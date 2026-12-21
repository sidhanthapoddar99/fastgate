//! The skill's PostgreSQL recipe on a real server. Each test runs the recipe's commands in the
//! order a resource's lifecycle does: the server and its template once, then copies, then the
//! release.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

mod around;
mod client;
mod copies;
mod core;
mod migrated;
mod recovery;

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
    let mut names: Vec<String> = lines
        .lines()
        .map(|line| line.split('=').next().unwrap().to_ascii_uppercase())
        .collect();
    names.sort();
    let count = names.len();
    names.dedup();
    assert_eq!(
        names.len(),
        count,
        "a run refuses a name given twice: {names:?}"
    );
    lines
        .lines()
        .map(|line| line.split_once('=').unwrap())
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}
