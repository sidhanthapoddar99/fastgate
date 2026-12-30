//! Real Cargo builds of several checkouts of one project that take turns on its build lanes.

use crate::common::busy::{Running, piped, until_beside, until_beside_all, until_output};
use crate::common::interrupt::interrupt_when;
use crate::common::{Sample, code, fixture, git, guard_off};
use fastgate_base::test_wait::until;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

mod by_default;
mod mixes;
mod more_lanes;
mod old_builds;
mod own_folder;
mod ram;
mod refusals;
mod upkeep;

/// The outside crate. Its build script tells of each build, and takes as long as there is a `SLOW`.
/// The crate's value is 1, or what `OUTSIDE_VALUE` or a program on `PATH` says, which the script
/// does not tell Cargo. It watches the file that the program names, if any.
const OUTSIDE: &str = r#"
=== Cargo.toml
package = { name = "outside", version = "1.0.0", edition = "2024" }
=== src/lib.rs
pub fn one() -> u32 { include!(concat!(env!("OUT_DIR"), "/value")) * if cfg!(two) { 2 } else { 1 } }
=== build.rs
fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let mut value = std::env::var("OUTSIDE_VALUE").unwrap_or("1".into());
    if let Ok(told) = std::process::Command::new("outside-value").output() {
        let told = String::from_utf8(told.stdout).unwrap();
        let (first, watch) = told.split_once('\n').unwrap();
        value = first.into();
        for file in watch.lines() { println!("cargo::rerun-if-changed={file}"); }
    }
    std::fs::write(std::env::var("OUT_DIR").unwrap() + "/value", value).unwrap();
    let mut log = std::fs::File::options().append(true).open("LOG").unwrap();
    std::io::Write::write_all(&mut log, b"built\n").unwrap();
    while std::path::Path::new("SLOW").exists() { std::thread::yield_now(); }
}
"#;

/// The project. Every test of its crate passes only when the code's value is the one in `want`,
/// and `waits` runs for as long as there is a file `slow`. A run of one target takes every free
/// thread, one of two checks takes two.
const PROJECT: &str = r#"
=== .gitignore
target
.git-fixture-home
=== Cargo.toml
workspace = { resolver = "3", members = ["app"] }
=== app/Cargo.toml
package = { name = "app", version = "1.0.0", edition = "2024" }
dependencies.outside.git = "file://OUTSIDE"
=== app/src/main.rs
fn main() { print!("{}", app::value()); }
=== app/tests/whole.rs
#[test] fn whole() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_app")).output().unwrap();
    assert_eq!(out.stdout, std::fs::read("want").unwrap());
}
=== app/src/lib.rs
/// ```
/// let want = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/want")).unwrap();
/// assert_eq!(app::value().to_string(), want);
/// ```
mod number;
pub fn value() -> u32 { outside::one() * number::VALUE }
#[test] fn unit() { assert_eq!(value().to_string(), std::fs::read_to_string("want").unwrap()); }
#[test] fn waits() {
    while std::path::Path::new("slow").exists() {
        std::fs::write("began", "").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
"#;

const RUN: [&str; 3] = ["run", "app.unit", "--no-cache"];
/// The one part of the config that a project can leave out: it says that checkouts share builds.
const SHARES: (&str, &str) = ("languages/rust.yaml", "share-builds: true\n");
const TESTS: &str = "test: { unit: { packages: [app] } }\n";

/// Checkouts of one project with one crate, which needs a crate from a Git repository.
struct Lab {
    sample: Sample,
    /// Holds every checkout but the first, the outside crate and Cargo's home.
    more: tempfile::TempDir,
    /// A home on another file system, when the test needs one.
    far: Option<tempfile::TempDir>,
}

impl Lab {
    fn new() -> Option<Self> {
        if guard_off() {
            return None;
        }
        let more = tempfile::tempdir().expect("a folder for checkouts");
        let sample = Sample::without_repo(&[]);
        let far = None;
        let lab = Self { sample, more, far };
        let (root, outside) = (lab.first(), lab.more.path().join("outside"));
        let at = |name: &str| lab.more.path().join(name).display().to_string();
        fs::write(at("built"), "").expect("build log");
        let crates = OUTSIDE.replace("LOG", &at("built"));
        unpack(&outside, &crates.replace("SLOW", &at("slow")));
        commit(&outside);
        unpack(root, &PROJECT.replace("OUTSIDE", &at("outside")));
        lab.config(TESTS, &[SHARES]);
        Lab::give(root, 1, 1);
        lab.cargo(root, &["generate-lockfile"]);
        commit(root);
        Some(lab)
    }

    /// Gives the first checkout a boundary with these `tests`, and the config files `more`.
    fn config(&self, tests: &str, more: &[(&str, &str)]) {
        let app = format!(
            "language: rust\npaths: ['**']\nlint: false\nformat: false\ntypecheck: false\n\
             parallel: false\ncustom: {{ quick: {{ type: test, run: ['true'], reads: [] }} }}\n\
             {tests}"
        );
        let usual = [
            ("fastgate.yaml", "id: lanes\n"),
            ("boundaries/app.yaml", &app),
        ];
        self.sample.config(&[&usual, more].concat());
    }

    /// Writes the settings of the machine.
    fn settings(&self, text: &str) {
        write(&self.home(), "fastgate.yaml", text);
    }

    /// Runs Cargo in `root` as a person would.
    fn cargo(&self, root: &Path, args: &[&str]) {
        let mut cargo = Command::new("cargo");
        cargo.args(args).current_dir(root);
        cargo.envs(fixture::tool_homes());
        let out = cargo.env("CARGO_HOME", self.more.path().join("cargo"));
        let out = out.output().expect("cargo");
        assert!(out.status.success(), "{args:?}: {out:?}");
    }

    fn first(&self) -> &Path {
        self.sample.dir.path()
    }

    /// One more checkout, whose code has `value`.
    fn checkout(&self, name: &str, value: u32) -> PathBuf {
        let path = self.more.path().join(name);
        let at = path.to_str().expect("UTF-8");
        git(self.first(), &["worktree", "add", "-q", "--detach", at]);
        Self::give(&path, value, value);
        path
    }

    /// Gives the crate `value`, and its tests `want`. The files keep one old time, so no file time
    /// tells one value's code from another's.
    fn give(root: &Path, value: u32, want: u32) {
        let app = root.join("app");
        write(
            &app,
            "src/number.rs",
            &format!("pub const VALUE: u32 = {value};"),
        );
        write(&app, "want", &want.to_string());
        let files = [
            "src/number.rs",
            "src/lib.rs",
            "src/main.rs",
            "tests/whole.rs",
        ];
        let mut touch = Command::new("touch");
        touch.args(["-d", "@1600000000"]).args(files);
        assert!(touch.current_dir(app).status().expect("touch").success());
    }

    fn command(&self, root: &Path, args: &[&str]) -> Command {
        let mut command = self.text(root, args);
        command.arg("--json");
        command
    }

    /// The command of a run that reports in text.
    fn text(&self, root: &Path, args: &[&str]) -> Command {
        let mut command = fixture::command_in(root, &self.home(), &self.sample.runtime());
        command.env("CARGO_HOME", self.more.path().join("cargo"));
        command.env_remove("RUSTC_WRAPPER").args(args);
        command
    }

    fn home(&self) -> PathBuf {
        let home = self.far.as_ref().unwrap_or(&self.sample.home);
        home.path().join("fastgate")
    }

    fn report(&self, root: &Path, args: &[&str]) -> Report {
        Report::of(&mut self.command(root, args))
    }

    /// Runs the crate's tests in `root`.
    fn run(&self, root: &Path) -> Report {
        self.report(root, &RUN)
    }

    /// Runs them until the test `waits` holds the lane. It ends when [`release`] is called.
    fn hold(&self, root: &Path) -> Running {
        write(&root.join("app"), "slow", "");
        let began = root.join("app/began");
        let _ = fs::remove_file(&began);
        let mut command = self.command(root, &["run", "app.unit", "app.quick", "--no-cache"]);
        let mut child = piped(&mut command);
        until_beside(&mut child, "the test began", || began.exists());
        child
    }

    fn lanes(&self) -> PathBuf {
        let project = fastgate_store::ProjectId::explicit("lanes").expect("an ID");
        let projects = self.home().join("cache");
        projects.join(project.folder_name()).join("lanes")
    }

    /// The numbers of the lanes there are.
    fn numbers(&self) -> Vec<u32> {
        let there = |number: &u32| self.lanes().join(number.to_string()).exists();
        (1..9).filter(there).collect()
    }

    /// Sets how long lane 1 is worth waiting for.
    fn patience(&self, time: Duration) {
        let cold = json!({ "ms": time.as_millis(), "filled": true });
        write(&self.lanes(), "1/cold.json", &cold.to_string());
    }

    /// How long the builds in lane 1 took until one succeeded, when one has.
    fn cold(&self) -> (u64, bool) {
        let cold = fs::read(self.lanes().join("1/cold.json")).unwrap_or_default();
        let cold: Value = serde_json::from_slice(&cold).unwrap_or_default();
        (cold["ms"].as_u64().unwrap_or(0), cold["filled"] == true)
    }

    /// How many times the outside crate was built.
    fn outside_builds(&self) -> usize {
        let log = fs::read_to_string(self.more.path().join("built"));
        log.expect("build log").lines().count()
    }
}

/// What one run printed.
#[derive(Debug)]
struct Report {
    exit: i32,
    doc: Value,
    stderr: String,
}

impl Report {
    fn of(command: &mut Command) -> Self {
        Self::from(&command.output().expect("fastgate"))
    }

    fn from(out: &Output) -> Self {
        let doc = serde_json::from_slice(&out.stdout);
        let doc = doc.unwrap_or_else(|why| panic!("{why}: {out:?}"));
        let (exit, stderr) = (code(out), String::from_utf8_lossy(&out.stderr).into());
        Self { exit, doc, stderr }
    }

    fn target(&self) -> &Value {
        &self.doc["targets"][0]
    }

    /// That the run had this exit code, and built at `placement` for a reason that has `reason`.
    #[track_caller]
    fn went(&self, exit: i32, placement: &str, reason: &str) {
        let at = self.target()["build_placement"].as_str();
        let why = self.target()["build_placement_reason"].as_str();
        let ok = self.exit == exit && at == Some(placement);
        let why = why.unwrap_or_default();
        assert!(ok && why.contains(reason), "{reason}: {self:?}");
    }

    #[track_caller]
    fn built_in(&self, lane: u32, exit: i32) {
        self.went(exit, "lane", &format!("build lane {lane}, /"));
    }

    /// That the run passed in the checkout's own folder, and why it did not take a lane.
    #[track_caller]
    fn built_outside(&self, reason: &str) {
        self.went(0, "disk", reason);
    }

    /// That the check for stale builds built again because of `file`.
    #[track_caller]
    fn rebuilt(&self, file: &str) {
        let files = &self.target()["stale_build_guard"]["files"];
        assert_eq!(*files, json!([file]), "{self:?}");
    }
}

fn write(root: &Path, name: &str, text: &str) -> PathBuf {
    let path = root.join(name);
    crate::common::write(root, name, text);
    path
}

/// Writes the files that `text` holds, each below a line with its name.
fn unpack(root: &Path, text: &str) {
    for file in text.split("=== ").skip(1) {
        let (name, text) = file.split_once('\n').expect("a name");
        write(root, name, text);
    }
}

fn commit(root: &Path) {
    git(root, &["init", "-q"]);
    git(root, &["add", "-A"]);
    git(root, &["commit", "-qm", "fixture"]);
}

/// Lets the test that [`Lab::hold`] waits for end, and the run `child` with it.
fn release(root: &Path, child: Running) {
    fs::remove_file(root.join("app/slow")).expect("slow");
    child
        .wait_with_output()
        .expect("the run that held the lane");
}

#[test]
fn checkouts_take_turns_and_each_gets_its_own_result() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    // A first fill that fails leaves the lane to the next run.
    write(a, "app/src/number.rs", "compile_error!(\"no code\");");
    let report = lab.run(a);
    report.went(report.exit.max(1), "lane", "");
    let (failed, filled) = lab.cold();
    assert!(failed > 0 && !filled, "{report:?}");
    Lab::give(a, 1, 1);
    let odd = |not: &str| format!("#[test] fn odd() {{ assert!({not}cfg!(odd)); }}\n");
    write(a, "app/tests/odd.rs", &odd("!"));
    for root in [&b, a, &b, a] {
        lab.run(root).built_in(1, 0);
    }
    // The time of the failed build counts, because it built the outside crate.
    let (ms, filled) = lab.cold();
    assert!(ms > failed && filled);
    // The second checkout builds no outside crate.
    assert_eq!(lab.outside_builds(), 1);
    Lab::give(&b, 2, 1);
    lab.run(&b).built_in(1, 1);
    Lab::give(&b, 2, 2);
    // Other compiler flags in one of them.
    let flags = "[build]\nrustflags = ['--cfg', 'odd']\n";
    write(&b, ".cargo/config.toml", flags);
    write(&b, "app/tests/odd.rs", &odd(""));
    for root in [&b, a, &b] {
        lab.run(root).built_in(1, 0);
    }
    // The lane holds what Cargo builds.
    assert!(!a.join("target/debug/build").exists());
}

#[test]
fn a_wrapper_path_that_two_checkouts_share_gives_neither_the_others_code() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    // Cargo then has one name for both checkouts' builds, and finds every file older than them.
    let one_name = "for arg do shift; set -- \"$@\" \
                    \"$(printf %s \"$arg\" | sed 's|/ids/[0-9a-f]*/env|/ids/same/env|')\"; done";
    let path = fixture::cargo_shim(lab.more.path(), one_name);
    let run = |root: &Path| Report::of(lab.command(root, &RUN).env("PATH", &path));
    drop(run(a));
    let same = lab.lanes().join("1/ids/same");
    fs::create_dir(&same).expect("the shared wrapper's folder");
    std::os::unix::fs::symlink("/usr/bin/env", same.join("env")).expect("the shared wrapper");
    run(a).built_in(1, 0);
    let second = run(&b);
    second.built_in(1, 0);
    second.rebuilt("package root changed");
    run(a).built_in(1, 0);
    Lab::give(&b, 2, 1);
    run(&b).built_in(1, 1);
}

#[test]
fn a_checkout_edited_copied_or_brought_back_in_a_lane_gets_the_code_it_has() {
    let Some(lab) = Lab::new() else { return };
    let a = lab.first();
    lab.run(a).built_in(1, 0);
    // The edit keeps the old file time.
    Lab::give(a, 3, 3);
    let edited = lab.run(a);
    edited.built_in(1, 0);
    edited.rebuilt("app/src/number.rs");
    Lab::give(a, 1, 1);
    lab.run(a).built_in(1, 0);
    let copy = lab.more.path().join("copy");
    let copies = || {
        let done = Command::new("cp").arg("-a").args([a, &copy]).status();
        assert!(done.expect("cp").success());
    };
    copies();
    Lab::give(&copy, 4, 4);
    lab.run(&copy).built_in(1, 0);
    lab.run(a).built_in(1, 0);
    let count = |dir: &str| {
        let dir = lab.lanes().join("1/build").join(dir);
        fs::read_dir(dir).expect("a folder of the lane").count()
    };
    let kept = [
        "debug/incremental",
        "debug/build/app",
        ".fastgate-build-guard",
    ];
    let before = kept.map(count);
    // Another checkout at the path of one that is gone.
    fs::remove_dir_all(&copy).expect("remove the copy");
    copies();
    lab.run(&copy).built_in(1, 0);
    let state = fs::read(lab.lanes().join("1/state.json")).expect("the lane's record");
    let state: Value = serde_json::from_slice(&state).expect("JSON");
    let users = state["users"].as_object().map(serde_json::Map::len);
    assert_eq!(users, Some(2), "{state:#}");
    // Nothing of the one that is gone stays.
    assert_eq!(kept.map(count), before);
    assert_eq!(lab.outside_builds(), 1);
}

#[test]
fn checkouts_that_start_together_wait_for_the_one_that_fills_the_first_lane() {
    let Some(lab) = Lab::new() else { return };
    let mut roots = vec![lab.first().to_owned()];
    roots.extend((2..=4).map(|value| lab.checkout(&format!("c{value}"), value)));
    let slow = write(lab.more.path(), "slow", "");
    let start = |root: &PathBuf| piped(&mut lab.command(root, &RUN));
    let mut runs: Vec<_> = roots.iter().map(start).collect();
    until_beside_all(&mut runs, "the first fill", || lab.outside_builds() == 1);
    std::thread::sleep(Duration::from_secs(3));
    fs::remove_file(slow).expect("slow");
    // The small crates' own tests take about as long as this fill did.
    until_beside_all(&mut runs, "the fill ends", || lab.cold().1);
    lab.patience(Duration::from_secs(600));
    for run in runs {
        Report::from(&run.wait_with_output().expect("fastgate")).built_in(1, 0);
    }
    assert_eq!((lab.numbers(), lab.outside_builds()), (vec![1], 1));
}

/// The run says on stderr when another checkout has the lane it needs.
fn waiting_for_lane(command: &mut Command, text: &str) -> Running {
    let mut run = piped(command);
    let mut stderr = run.stderr.take().expect("stderr");
    let _ = until_output(&mut run, &mut stderr, "the wait for a lane", |bytes| {
        String::from_utf8_lossy(bytes).contains(text)
    });
    run.stderr = Some(stderr);
    run
}

#[test]
fn a_run_waits_for_a_busy_lane_and_makes_one_more_when_that_takes_too_long() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.report(&b, &["run", "app.unit"]).built_in(1, 0);
    lab.patience(Duration::from_secs(600));
    let holder = lab.hold(a);
    // The check's time limit ends the wait too.
    let soon = [&RUN[..], &["--set", "app.unit.limit=2s"]].concat();
    let late = lab.report(&b, &soon);
    let told = late.doc["diagnostics"].to_string();
    assert!(told.contains("every build lane stayed busy"), "{told}");
    assert_eq!(late.exit, 3);
    // A run that builds nothing needs no lane.
    let reused = lab.report(&b, &["run", "app.unit"]);
    assert_eq!(reused.exit, 0, "{reused:?}");
    assert!(!reused.stderr.contains("has build lane"), "{reused:?}");
    // Ctrl-C ends the wait.
    let log = lab.more.path().join("stderr");
    let mut logged = lab.command(&b, &RUN);
    logged.stderr(fs::File::create(&log).expect("log"));
    let waiting = || fs::read_to_string(&log).is_ok_and(|text| text.contains("has build lane"));
    let stopped = interrupt_when(&mut logged, waiting);
    assert_eq!(code(&stopped), 130, "{stopped:?}");
    let told = fs::read_to_string(&log).expect("stderr");
    assert!(told.contains(" has build lane 1, for "), "{told}");
    assert!(!told.contains("place"), "{told}");
    let waits = waiting_for_lane(&mut lab.command(&b, &RUN), "has build lane");
    release(a, holder);
    Report::from(&waits.wait_with_output().expect("fastgate")).built_in(1, 0);
    assert_eq!(lab.numbers(), [1]);
    lab.patience(Duration::from_millis(1));
    let holder = lab.hold(a);
    lab.run(&b).built_in(2, 0);
    release(a, holder);
}

/// Freezes the run's launcher scope via cgroup v2 `cgroup.freeze` so a starter kill leaves the
/// test running in its sibling runner slice across the teardown window, and always thaws on drop.
/// Using cgroup freeze instead of `SIGSTOP` avoids POSIX orphaned-process-group `SIGHUP+SIGCONT`
/// waking the launcher when its starter dies with no subreaper in the session.
struct PausedLauncher(PathBuf);

impl PausedLauncher {
    fn pause_sole_run(lab: &Lab, holder: &mut Running) -> Result<Self, String> {
        let store = fastgate_queue::store::Store::at(&lab.sample.runtime().join("fastgate/queue"))
            .expect("private queue store");
        let scan = store.scan().expect("scan private queue");
        assert_eq!(scan.leases.len(), 1, "expected one live lease in lab");
        let record = store
            .launch_record(scan.leases[0].lease.run())
            .expect("read launch record")
            .expect("live launch record");
        let (Some(slice_dir), Some(scope)) = (record.slice_dir, record.scope) else {
            return Err("needs a systemd launcher scope".into());
        };
        let scope_dir = slice_dir.join(scope);
        let freeze = scope_dir.join("cgroup.freeze");
        if let Err(err) = fs::write(&freeze, "1") {
            return match err.kind() {
                std::io::ErrorKind::NotFound
                | std::io::ErrorKind::PermissionDenied
                | std::io::ErrorKind::ReadOnlyFilesystem
                | std::io::ErrorKind::Unsupported => {
                    Err(format!("needs writable {}: {err}", freeze.display()))
                }
                _ => panic!("freeze {}: {err}", freeze.display()),
            };
        }
        let guard = Self(freeze);
        let events = scope_dir.join("cgroup.events");
        until_beside(holder, "the launcher scope froze", || {
            fs::read_to_string(&events)
                .is_ok_and(|text| text.lines().any(|line| line == "frozen 1"))
        });
        Ok(guard)
    }
}

impl Drop for PausedLauncher {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, "0");
    }
}

#[test]
fn a_test_that_outlives_its_run_keeps_the_lane() {
    let Some(lab) = Lab::new() else { return };
    let (a, b) = (lab.first(), lab.checkout("b", 2));
    lab.run(a).built_in(1, 0);
    lab.patience(Duration::from_millis(1));
    let mut holder = lab.hold(a);
    // Freeze the launcher's scope before SIGKILLing the starter so the test survives past the
    // starter's own FD closing, exercising the inherited lane lock across the teardown window.
    let paused = match PausedLauncher::pause_sole_run(&lab, &mut holder) {
        Ok(paused) => paused,
        Err(why) => {
            release(a, holder);
            eprintln!("skipped a_test_that_outlives_its_run_keeps_the_lane: {why}");
            return;
        }
    };
    holder.kill().expect("kill the run");
    holder.wait().expect("the killed run");
    let began = a.join("app/began");
    fs::remove_file(&began).expect("began");
    until("the test still runs", || began.exists());
    lab.run(&b).built_in(2, 0);
    // Thawing the launcher lets starter-death teardown stop the test even while `slow` remains.
    drop(paused);
    until("the lane is free", || {
        let lock = fs::File::open(lab.lanes().join("1/lock")).expect("lock");
        lock.try_lock().is_ok()
    });
    fs::remove_file(a.join("app/slow")).expect("slow");
    Lab::give(a, 5, 5);
    lab.run(a).built_in(1, 0);
}

#[test]
fn a_cargo_that_fastgate_does_not_start_builds_in_the_checkouts_own_folder() {
    let Some(lab) = Lab::new() else { return };
    let a = lab.first();
    let inner = r#"
=== inner/Cargo.toml
package = { name = "inner", version = "0.1.0" }
workspace = {}
=== inner/src/lib.rs
=== app/tests/inner.rs
#[test] fn builds() {
    let mut cargo = std::process::Command::new("cargo");
    assert!(cargo.arg("build").current_dir("../inner").status().unwrap().success());
}
"#;
    unpack(a, inner);
    lab.run(a).built_in(1, 0);
    assert!(a.join("inner/target/debug").exists());
    assert!(!lab.lanes().join("1/build/debug/build/inner").exists());
    lab.cargo(a, &["test", "--no-run"]);
    // The checkout's own folder was empty.
    assert_eq!(lab.outside_builds(), 2);
    lab.run(a).built_in(1, 0);
    assert_eq!(lab.outside_builds(), 2);
}
