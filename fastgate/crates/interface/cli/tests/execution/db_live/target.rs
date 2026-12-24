//! A Rust target with `database`: one session in the run's own share, a copy for each case, and a
//! pass that rests on what the database gives.

use super::*;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::interrupt::interrupt_when;
use crate::common::{assert_json_exit, assert_reused, commit, fixture, stdout, target};
use fastgate_db::wire::{Conn, Target};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Command;

const SOURCE: &str = r#"
use std::{env::var, fs, path::PathBuf, time::Duration};

/// Writes what the case sees, and waits until the test that runs fastgate lets it go on.
fn case(name: &str) {
    let seen = PathBuf::from(var("SEEN").unwrap());
    let one = |name: &str| var(name).unwrap_or_default();
    let names = ["APP_URL", "DATABASE_URL", "PGHOST", "PGPORT", "PGSERVICE", "OTHER", "OWN", "PGHOSTADDR"];
    let text: String = names.map(|name| format!("{}\n", one(name))).concat();
    fs::write(seen.join(format!("{name}.part")), text).unwrap();
    fs::rename(seen.join(format!("{name}.part")), seen.join(name)).unwrap();
    let hold = seen.join("hold");
    while hold.exists() { std::thread::sleep(Duration::from_millis(5)); }
}
#[test] #[ignore] fn a() { case("a") }
#[test] #[ignore] fn b() { case("b") }
#[test] fn plain() { panic!("only the ignored cases run") }
"#;

const CONFIG: &str = r#"
[target.db]
runner = "rust"
lib = true
run-ignored = "only"
database = "d"
budget = "30s"
env = { OWN = "own", OTHER = "postgres://dev@127.0.0.1:1/dev" }

[cache]

[target.plain]
runner = "command"
command = ["true"]

[database.d]
image = "postgres:19.0-alpine"
schemas = ["test_d"]
inputs = ["m.sql"]
build-template = ["sh", "build.sh"]
env = { APP_URL = "{url}" }
"#;

pub(super) struct Project {
    pub(super) sample: Sample,
    _fixture: Fixture,
    pub(super) seen: PathBuf,
}

impl Project {
    pub(super) fn new() -> Self {
        let (sample, fixture) = database_sample();
        let seen = sample.home.path().join("seen");
        std::fs::create_dir(&seen).unwrap();
        let project = Self {
            seen,
            _fixture: fixture,
            sample,
        };
        std::fs::create_dir_all(dir_of(&project).join("src")).unwrap();
        project.write("src/lib.rs", SOURCE);
        project.write(
            "Cargo.toml",
            "[package]\nname = 'db-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
        );
        project.write("build.sh", "true\n");
        project.write(".gitignore", "/target\n");
        fixture::lock(dir_of(&project), "db-fixture");
        project.write("fastgate.toml", &crate::common::bounded(CONFIG));
        project.write(".fastignore", "/target/\n");
        commit(dir_of(&project), "a crate with database cases");
        project
    }

    pub(super) fn write(&self, name: &str, text: &str) {
        self.sample.write(name, text);
    }

    /// Replaces `from` by `to` in the project's config.
    pub(super) fn configure(&self, from: &str, to: &str) {
        let file = dir_of(self).join("fastgate.toml");
        let text = crate::common::project_text(&file).unwrap();
        assert!(text.contains(from), "{text}");
        crate::common::write_test_project(&file, text.replace(from, to)).unwrap();
        self.write(".fastignore", "/target/\n");
    }

    pub(super) fn home(&self) -> PathBuf {
        self.sample.home.path().join("fastgate")
    }

    pub(super) fn command(&self, args: &[&str]) -> Command {
        let runtime = self.sample.runtime();
        let mut command = fixture::command_in(dir_of(self), &self.home(), &runtime);
        command.env("DOCKER_HOST", docker_host()).args(args);
        command.env("SEEN", &self.seen);
        command
    }

    fn run(&self, exit: i32) -> Value {
        let out = self.command(&["run", "db", "plain", "--json"]).output();
        assert_json_exit(&out.unwrap(), exit)
    }

    /// The cases that ran since the last call.
    pub(super) fn ran(&self) -> Vec<String> {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(&self.seen).unwrap() {
            let path = entry.unwrap().path();
            names.push(path.file_name().unwrap().to_str().unwrap().to_owned());
            std::fs::remove_file(path).unwrap();
        }
        names.sort();
        names
    }

    pub(super) fn status(&self) -> Value {
        let out = self.command(&["db", "status", "--json"]).output().unwrap();
        assert_json_exit(&out, 0)
    }

    /// No copy and no session is left on the server, which still runs.
    #[track_caller]
    pub(super) fn assert_nothing_left(&self) {
        let status = self.status();
        let shard = &status["db"]["servers"][0]["shards"][0];
        assert_eq!(shard["copies"], json!([]), "{status}");
        assert_eq!(shard["runs"], json!([]), "{status}");
        assert_eq!(shard["builds"], json!([]), "{status}");
    }
}

pub(super) fn dir_of(project: &Project) -> &Path {
    project.sample.dir.path()
}

/// What the case `name` saw, in the order its source writes it.
pub(super) fn saw(project: &Project, name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(project.seen.join(name)).unwrap();
    text.split('\n').map(str::to_owned).collect()
}

/// A connection by `url`, as the case that was given it would open one.
pub(super) fn connect(url: &str) -> Conn {
    try_connect(url).expect("the copy lets its case in")
}

/// [`connect`], with the server's refusal as an error.
pub(super) fn try_connect(url: &str) -> Result<Conn, fastgate_db::wire::PgError> {
    let rest = url.strip_prefix("postgresql://").expect("a URL");
    let (sign_in, place) = rest.split_once('@').expect("a user");
    let (user, password) = sign_in.split_once(':').expect("a password");
    let (host, database) = place.split_once('/').expect("a database");
    let (host, port) = host.split_once(':').expect("a port");
    let database = database.split('?').next().expect("a name");
    Conn::connect(&Target {
        host: host.into(),
        port: port.parse().expect("a port"),
        user: user.into(),
        password: Some(password.into()),
        database: database.into(),
        timeout: Duration::from_secs(10),
        until: None,
    })
}

pub(super) fn cache<'a>(report: &'a Value, name: &str) -> &'a str {
    let row = target(report, name);
    row["cache"]["state"].as_str().unwrap_or_default()
}

/// Connection settings around the run, and those that the runner adds of its own from Cargo's
/// `[env]`, never reach a case bound to its copy.
#[test]
fn cases_run_beside_each_other_on_copies_of_their_own() {
    let project = Project::new();
    // Cargo leaves a name alone that the run inherits, so no name is in both.
    project.write(
        ".cargo/config.toml",
        "[env]\nPGSERVICE = \"inert\"\nOTHER = \"postgres://inert@127.0.0.1:1/inert\"\n",
    );
    commit(dir_of(&project), "Cargo adds connection settings");
    std::fs::write(project.seen.join("hold"), "").unwrap();
    let mut command = project.command(&["run", "db"]);
    let command = command
        .env("PGHOSTADDR", "127.0.0.2")
        .env("DATABASE_URL", "postgres://dev/dev");
    let mut starter = Starter::spawn(command, dir_of(&project));
    for name in ["a", "b"] {
        starter.wait_for(&project.seen.join(name), "both cases to run at once");
    }
    let (a, b) = (saw(&project, "a"), saw(&project, "b"));
    assert_ne!(a[0], b[0], "each case has its own copy");
    for case in [&a, &b] {
        assert_eq!(case[0], case[1], "both names lead to the copy");
        assert_eq!(case[2], "127.0.0.1");
        assert_eq!(
            case[4..],
            ["", "", "own", "", ""],
            "no other database is named"
        );
    }
    let schema = a[0].rsplit("%3D").next().unwrap();
    let create = format!("CREATE TABLE {schema}.only_in_a ()");
    connect(&a[0]).execute(&create).unwrap();
    let count = "SELECT count(*) FROM pg_class WHERE relname = 'only_in_a'";
    for (case, found) in [(&a, "1"), (&b, "0")] {
        let rows = connect(&case[0]).query(count).unwrap();
        assert_eq!(rows[0][0].as_deref(), Some(found));
    }
    let status = project.status();
    let shard = &status["db"]["servers"][0]["shards"][0];
    assert_eq!(
        shard["runs"].as_array().unwrap().len(),
        1,
        "one session: {status}"
    );
    std::fs::remove_file(project.seen.join("hold")).unwrap();
    let out = starter.finish();
    assert!(out.status.success());
    project.assert_nothing_left();
}

/// The image's content is the one thing that only the database gives the pass: every other one is a
/// file or a setting that the target's own pass rests on as well.
#[test]
fn a_pass_rests_on_what_the_database_gives() {
    let project = Project::new();
    let image = Image::tagged();
    project.configure("postgres:19.0-alpine", &image.0);
    let env = "env = { APP_URL = \"{url}\" }";
    let hook = "after-copy = { command = [\"sh\", \"hook.sh\"] }";
    project.configure(env, &format!("{env}\n{hook}"));
    project.write("hook.sh", "test -n \"$FASTGATE_DB_URL\"\n");
    commit(dir_of(&project), "the database image and a hook");
    for what in ["the first run", "the image's content"] {
        if what != "the first run" {
            image.change();
        }
        let report = project.run(0);
        assert_eq!(project.ran(), ["a", "b"], "{what}: {report}");
        assert_reused(&project.run(0), &["db", "plain"]);
        assert_eq!(project.ran(), [""; 0], "a reused target opens no session");
    }
    project.write("hook.sh", "if false; then docker ps; fi\n");
    for _ in 0..2 {
        let report = project.run(0);
        let why = &target(&report, "db")["cache"]["why"];
        assert!(why.to_string().contains("`docker` in `hook.sh`"), "{why}");
    }
    project.assert_nothing_left();
}

#[test]
fn the_pass_of_a_narrowed_run_rests_on_the_database_too() {
    let project = Project::new();
    let root = dir_of(&project);
    std::fs::remove_dir_all(root.join(".fastgate-settings")).unwrap();
    write_workspace(root, &[("one", "", ""), ("two", "", "")]);
    let (head, _) = SOURCE.split_once("#[test]").unwrap();
    for (name, case) in [("one", "a"), ("two", "b")] {
        let case = format!("{head}#[test] #[ignore] fn {case}() {{ case(\"{case}\") }}\n");
        project.write(&format!("{name}/src/lib.rs"), &case);
    }
    generate_lockfile(root);
    project.configure("lib = true", "cache-inputs = \"declared\"");
    // A target with variables of its own is not narrowed.
    project.configure("\nenv = { OWN", "\n# env = { OWN");
    let image = Image::tagged();
    project.configure("postgres:19.0-alpine", &image.0);
    commit(dir_of(&project), "two crates");
    let edit = || {
        let file = dir_of(&project).join("one/src/lib.rs");
        let text = crate::common::project_text(&file).unwrap();
        std::fs::write(file, format!("{text}// edited\n")).unwrap();
    };
    let narrowed = || {
        let args = ["run", "--changed", "HEAD", "--json"];
        assert_json_exit(&project.command(&args).output().unwrap(), 0);
        project.ran()
    };
    edit();
    for what in ["the edit reaches one crate", "the image's content"] {
        if what == "the image's content" {
            image.change();
        }
        assert_eq!(narrowed(), ["a"], "{what}");
        assert_eq!(narrowed(), [""; 0], "{what}, and the same narrowed run");
    }
}

/// A tag of the test's own, removed with the images that it made.
struct Image(String);

impl Image {
    fn tagged() -> Self {
        let image = Self(format!("{}:1", fastgate_db::wire::random_hex(8).unwrap()));
        docker(&["tag", "postgres:19.0-alpine", &image.0], "");
        image
    }

    /// Moves the tag to an image with other content.
    fn change(&self) {
        let recipe = "FROM postgres:19.0-alpine\nLABEL fastgate.test=1\n";
        docker(&["build", "--quiet", "--tag", &self.0, "-"], recipe);
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        docker(&["image", "rm", "--force", &self.0], "");
    }
}

fn docker(args: &[&str], input: &str) {
    use std::io::Write;
    let mut command = Command::new("docker");
    command.env("DOCKER_HOST", docker_host()).args(args);
    command.stdin(std::process::Stdio::piped());
    command.stdout(std::process::Stdio::null());
    let mut child = command.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success(), "docker {args:?}");
}

/// No command of the target runs while a hook of its database does, and the target's other case
/// waits for the only slot. The hook's time is the target's all the same.
#[test]
fn a_hook_that_takes_too_long_meets_the_targets_time_limit() {
    let project = Project::new();
    project.configure(
        "run-ignored = \"only\"",
        "run-ignored = \"only\"\nparallel = false",
    );
    commit(dir_of(&project), "one case at a time");
    project.run(0);
    assert_eq!(project.ran(), ["a", "b"], "the build is made");
    let env = "env = { APP_URL";
    let hook = "after-copy = { command = [\"sh\", \"hook.sh\"] }";
    project.configure(env, &format!("{hook}\n{env}"));
    project.configure("budget = \"30s\"", "timeout = \"4s\"");
    project.write("hook.sh", "sleep 6\n");
    commit(dir_of(&project), "a slow hook");
    let report = project.run(3);
    let db = target(&report, "db");
    assert_eq!(db["status"], "not_run", "{report}");
    let why = report["diagnostics"].to_string();
    assert!(why.contains("reached its time cap"), "{report}");
    assert_eq!(project.ran(), [""; 0], "the first hook alone took too long");
    project.assert_nothing_left();
}

#[test]
fn a_template_that_does_not_build_is_a_target_that_did_not_run() {
    let project = Project::new();
    project.write("build.sh", "echo the migration is wrong; exit 1\n");
    let report = project.run(3);
    assert_eq!(target(&report, "db")["status"], "not_run", "{report}");
    let said = report["diagnostics"].as_array().unwrap();
    let said: Vec<_> = said.iter().filter(|one| one["code"] == "FG7007").collect();
    assert_eq!(said.len(), 1, "the reason is told once: {report}");
    assert!(
        said[0].to_string().contains("the migration is wrong"),
        "{report}"
    );
    assert_eq!(project.ran(), [""; 0]);
    project.assert_nothing_left();
}

#[test]
fn a_copy_that_cannot_be_dropped_is_never_a_pass() {
    let project = Project::new();
    let once = "test -e \"$SEEN/../tried\" || { touch \"$SEEN/../tried\"; exit 4; }\n";
    project.write("drop.sh", once);
    let hook =
        "before-drop = { command = [\"sh\", \"drop.sh\"], cases = [\"b\"] }\nenv = { APP_URL";
    project.configure("env = { APP_URL", hook);
    let fails = |how: &str| {
        let report = project.run(3);
        assert_eq!(
            project.ran(),
            ["a", "b"],
            "{how}, no pass was kept: {report}"
        );
        assert!(
            report.to_string().contains("before-drop"),
            "{how}: {report}"
        );
    };
    // The end of the session drops this copy, which its case could not.
    fails("once");
    project.assert_nothing_left();
    project.write("drop.sh", "exit 4\n");
    fails("each time");
    fails("each time");
}

#[test]
fn a_stopped_run_leaves_no_copy_and_no_session() {
    let project = Project::new();
    std::fs::write(project.seen.join("hold"), "").unwrap();
    let ready = || {
        ["a", "b"]
            .iter()
            .all(|name| project.seen.join(name).exists())
    };
    let out = interrupt_when(&mut project.command(&["run", "db"]), ready);
    assert_eq!(out.status.code(), Some(130), "{}", stdout(&out));
    project.assert_nothing_left();
}

#[test]
fn a_run_stopped_while_the_template_builds_leaves_no_session() {
    // On a busy machine the stop can end the first inspection before it gets as far as the lost
    // reply. Nothing may be left then either, and the case goes on until a reply was lost.
    let lost = (0..5).any(|_| stopped_while_the_template_builds());
    assert!(lost, "no Docker inspection ever lost its reply");
}

/// Whether the first Docker inspection of a run stopped in its template build lost its reply.
fn stopped_while_the_template_builds() -> bool {
    let project = Project::new();
    let building = project.seen.join("building");
    let script = format!("touch {}\nsleep 600\n", building.display());
    project.write("build.sh", &script);
    let mut command = project.command(&["run", "db"]);
    // The stop sweep can kill Docker while the opening thread checks
    // the server for cleanup. Lose the first reply even if the sweep
    // finished before Docker started, and leave the retry undisturbed.
    let bin = tempfile::tempdir().unwrap();
    let delay = format!(
        "if [ \"$1\" = inspect ] && [ -e '{}' ] && mkdir \"$0.once\" 2>/dev/null; then sleep 1.3; exit 1; fi",
        building.display()
    );
    command.env("PATH", fixture::shim(bin.path(), "docker", &delay));
    let out = interrupt_when(&mut command, || building.exists());
    assert_eq!(out.status.code(), Some(130), "{}", stdout(&out));
    project.assert_nothing_left();
    bin.path().join("bin/docker.once").is_dir()
}

/// The build ignores the polite stop, so the worker is still waiting for it when the launcher
/// kills the worker, and the worker's own cleanup never runs. The starter closes the session
/// instead, and its first Docker inspection loses its reply.
#[test]
fn a_worker_killed_before_its_cleanup_leaves_no_session() {
    let project = Project::new();
    let building = project.seen.join("building");
    let script = format!("trap '' TERM\ntouch '{}'\nsleep 600\n", building.display());
    project.write("build.sh", &script);
    let mut command = project.command(&["run", "db"]);
    let bin = tempfile::tempdir().unwrap();
    let lost = format!(
        "if [ \"$1\" = inspect ] && [ -e '{}' ] && mkdir \"$0.once\" 2>/dev/null; then exit 1; fi",
        building.display()
    );
    command.env("PATH", fixture::shim(bin.path(), "docker", &lost));
    let out = interrupt_when(&mut command, || building.exists());
    assert_eq!(out.status.code(), Some(130), "{}", stdout(&out));
    assert!(
        bin.path().join("bin/docker.once").is_dir(),
        "no reply was lost"
    );
    project.assert_nothing_left();
}

/// Eight cases share a server with room for a few, and the one that dies leaves its copy to nobody.
#[test]
fn a_small_server_makes_cases_wait_and_a_case_that_dies_leaves_no_copy() {
    let project = Project::new();
    let cases: String = (0..6)
        .map(|n| format!("#[test] #[ignore] fn c{n}() {{ case(\"c{n}\") }}\n"))
        .collect();
    let dies = SOURCE.replace("{ case(\"b\") }", "{ case(\"b\"); std::process::abort() }");
    project.write("src/lib.rs", &format!("{dies}{cases}"));
    let file = project.home().join("fastgate.toml");
    let limits = crate::common::project_text(&file).unwrap() + "max-connections = 30\n";
    std::fs::write(file, limits).unwrap();
    let report = project.run(1);
    let counts = &target(&report, "db")["cases"];
    assert_eq!(
        (&counts["passed"], &counts["failed"]),
        (&json!(7), &json!(1)),
        "{report}"
    );
    project.assert_nothing_left();
}

/// A case that prints its copy's password, its URL and a variable made from the URL.
const PRINTS_ITS_COPY: &str = r#"#[test] #[ignore] fn a() {
    let password = var("PGPASSWORD").unwrap();
    fs::write(PathBuf::from(var("SEEN").unwrap()).join("password"), &password).unwrap();
    println!("password {password} url {} app {}", var("DATABASE_URL").unwrap(), var("APP_URL").unwrap());
    eprint!("password split {}", &password[..9]);
    eprintln!("{} end", &password[9..]);
    panic!("shown");
}
"#;

/// The same as a command.
const COMMAND_PRINTS_ITS_COPY: &str = r#"printf '%s' "$PGPASSWORD" > "$SEEN/password-command"
echo "password-command $PGPASSWORD url $DATABASE_URL app $APP_URL"
printf 'password-command split %s' "$(printf '%s' "$PGPASSWORD" | cut -c1-9)" >&2
printf '%s end\n' "$(printf '%s' "$PGPASSWORD" | cut -c10-)" >&2
exit 1
"#;

/// A case may print the variables that lead to its copy. The copy's password is a secret of the
/// run as soon as the copy is made, so the report and the log hide it as they hide every other.
#[test]
fn a_case_or_a_command_that_prints_its_copy_shows_no_password() {
    let project = Project::new();
    let (head, _) = SOURCE.split_once("#[test]").unwrap();
    project.write("src/lib.rs", &format!("{head}{PRINTS_ITS_COPY}"));
    project.write("prints.sh", COMMAND_PRINTS_ITS_COPY);
    let prints = "[target.prints]\nboundary = 'fixture'\nrunner = \"command\"\ndatabase = \"d\"\n\
        command = [\"sh\", \"prints.sh\"]\n\n[cache]";
    project.configure("[cache]", prints);
    commit(
        dir_of(&project),
        "a case and a command that print their copies",
    );
    let out = project
        .command(&["run", "db", "prints", "--json", "--no-fail-fast"])
        .output()
        .unwrap();
    assert_no_password(&project, &out, &["password", "password-command"]);
}

/// The same through `case-wrap = ["fastgate", "wrap-db"]` inside `db session`: the wrapper opens
/// the copy itself, so the run never learns its password.
#[test]
fn a_wrapped_case_that_prints_its_copy_shows_no_password() {
    let project = Project::new();
    let (head, _) = SOURCE.split_once("#[test]").unwrap();
    project.write("src/lib.rs", &format!("{head}{PRINTS_ITS_COPY}"));
    let me = env!("CARGO_BIN_EXE_fastgate");
    // The session asks without waiting. Give its nested Rust build a quarter of 2 GiB
    // (the fixture's usual 512 MiB) without reserving the default 8 GiB for one case.
    let wrapped = format!(
        "[machine]\nmemory = '2GiB'\n\n[target.wrapped]\nboundary = 'fixture'\nrunner = \"rust\"\nlib = true\nrun-ignored = \"only\"\n\
         budget = \"30s\"\ncase-wrap = [{me:?}, \"wrap-db\"]\n\n[cache]"
    );
    project.configure("[cache]", &wrapped);
    commit(dir_of(&project), "a wrapped case that prints its copy");
    let session = ["db", "session", "d", "--", me, "run", "wrapped", "--json"];
    let out = project.command(&session).output().unwrap();
    assert_no_password(&project, &out, &["password"]);
}

/// The run failed on each case, and neither its log nor its output shows the password that the case
/// printed and left in one of the files `kept`.
#[track_caller]
fn assert_no_password(project: &Project, out: &std::process::Output, kept: &[&str]) {
    let printed =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    let passwords = kept.iter().map(|file| {
        std::fs::read_to_string(project.seen.join(file)).unwrap_or_else(|error| {
            // Never dump a potentially unredacted case while diagnosing a missing marker.
            let pattern = regex::Regex::new(r"\bFG[0-9]{4}\b").unwrap();
            let codes: Vec<_> = pattern.find_iter(&printed).map(|m| m.as_str()).collect();
            panic!(
                "missing case password marker {file} ({error}), {}, diagnostics {codes:?}",
                out.status
            );
        })
    });
    let passwords: Vec<String> = passwords.collect();
    let report = assert_json_exit(out, 1);
    let log = report["log"]["path"].as_str().expect("a log");
    let log = std::fs::read_to_string(log).expect("the run log must still exist");
    for file in kept {
        for shown in ["[redacted]", "split [redacted] end"] {
            assert!(log.contains(&format!("{file} {shown}")), "{file}: {log}");
        }
    }
    for password in &passwords {
        assert!(password.len() >= 16, "{password}");
        assert!(
            !log.contains(password),
            "the log shows the copy's password: {log}"
        );
        assert!(
            !printed.contains(password),
            "the report shows it: {printed}"
        );
    }
}

/// Such a process is of no case and of no command of the target, so the look that every case has
/// joined finds it. The cases keep their results, and the run is not green, because the process
/// could still have changed what the next copy is made from.
#[test]
fn a_process_that_a_template_build_left_is_named_beside_the_passed_cases() {
    let project = Project::new();
    let quiet = "</dev/null >/dev/null 2>&1";
    project.write("build.sh", &format!("sleep 303 {quiet} &\n"));
    crate::common::commit(dir_of(&project), "a build that leaves a process");
    let mut command = project.command(&["run", "db", "--json"]);
    let out = command.env("FG_TEST_SHORT_RETIREMENT", "1").output();
    let report = assert_json_exit(&out.unwrap(), 3);
    let row = target(&report, "db");
    assert_eq!(row["cases"]["passed"], 2, "{report}");
    let left = &row["left_running"];
    assert_eq!(left["program"], crate::common::program("sleep"), "{report}");
    assert_eq!(left["stopped"], true, "{report}");
    let said = report["diagnostics"].as_array().expect("diagnostics");
    let causes: Vec<_> = said.iter().map(|d| d["cause"].as_str().unwrap()).collect();
    let why = "target `db`: processes it left running after its command ended were killed, so its work may be unfinished";
    assert_eq!(causes, [why], "{report}");
}
