//! A target that declares no inputs reuses its pass until anything that its tests can see changes:
//! a file that Git tracks or would add, or the ignored state of its runner.

use super::rust::project_with;
use crate::common::{Sample, commit, document, git, target};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// Nothing but the runner and what it runs, and the switch that asks for every runner's passes.
const COMMAND: &str =
    "[cache]\nreuse = true\n[target.t]\nrunner = 'command'\ncommand = ['sh', 'note']\n";
const RUST: &str = "[cache]\nreuse = true\n[target.t]\nrunner = 'rust'\nlib = true\n";

/// Adds a line to `GIT/ran`, then waits while `GIT/hold` is there and `GIT/release` is not.
const NOTE: &str = "echo run >> 'GIT/ran'\nif [ -e 'GIT/hold' ]; then\n: > 'GIT/ready'\n\
                    while [ ! -e 'GIT/release' ]; do sleep 0.05; done\nfi\n";
const CASE: &str = r#"#[test]
fn counted() {
    use std::{fs, io::Write, path::Path};
    let git = Path::new("GIT");
    let log = fs::OpenOptions::new().create(true).append(true).open(git.join("ran"));
    log.unwrap().write_all(b"run\n").unwrap();
    if git.join("hold").exists() {
        fs::write(git.join("ready"), "").unwrap();
        while !git.join("release").exists() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
"#;

/// A project whose only test notes each time it runs in the main checkout's `.git`.
struct Project {
    sample: Sample,
    git: PathBuf,
}

impl Project {
    fn command(config: &str) -> Self {
        let project = Self::of(project_with(config, ""));
        project.write("note", NOTE);
        commit(project.root(), "the command");
        project
    }

    fn rust(config: &str) -> Self {
        let project = Self::of(project_with(config, ""));
        project.write("src/lib.rs", CASE);
        commit(project.root(), "the case");
        project
    }

    fn of(sample: Sample) -> Self {
        let git = sample.dir.path().join(".git");
        sample.write("data/input.txt", "one");
        Self { sample, git }
    }

    fn root(&self) -> &Path {
        self.sample.dir.path()
    }

    /// Writes a file that may name the folder of the notes.
    fn write(&self, path: &str, text: &str) {
        let git = self.git.to_str().expect("a plain path");
        self.sample.write(path, &text.replace("GIT", git));
    }

    /// How often the test ran in any checkout.
    fn ran(&self) -> usize {
        let notes = fs::read_to_string(self.git.join("ran"));
        notes.unwrap_or_default().lines().count()
    }

    fn run_in(&self, folder: &Path) -> Value {
        let mut command = self.sample.kept_command();
        let out = command
            .current_dir(folder)
            .args(["run", "--json", "t"])
            .output();
        let (report, exit) = document(&out.expect("the binary runs"));
        assert_eq!(exit, 0, "{report}");
        report
    }

    /// One run that must start the test, and then one that must not.
    #[track_caller]
    fn fresh_once(&self, what: &str) -> Value {
        let report = self.fresh(what);
        self.reused(what);
        report
    }

    #[track_caller]
    fn fresh(&self, what: &str) -> Value {
        let before = self.ran();
        let report = self.run_in(self.root());
        assert_eq!(self.ran(), before + 1, "{what}: {report}");
        report
    }

    #[track_caller]
    fn reused(&self, what: &str) -> Value {
        let before = self.ran();
        let report = self.run_in(self.root());
        assert_eq!(self.ran(), before, "{what}: {report}");
        assert!(!target(&report, "t")["reused"].is_null(), "{report}");
        report
    }

    /// One run whose test is held until `change` is made, and its report.
    fn run_held(&self, change: impl FnOnce(&Self)) -> Value {
        self.write(".git/hold", "");
        let child = self
            .sample
            .kept_command()
            .args(["run", "--json", "t"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = child.expect("the binary starts");
        let until = Instant::now() + Duration::from_secs(60);
        while !self.git.join("ready").is_file() {
            let running = child.try_wait().expect("its state").is_none();
            assert!(running && Instant::now() < until, "the test never ran");
            std::thread::sleep(Duration::from_millis(10));
        }
        change(self);
        self.write(".git/release", "");
        let out = child.wait_with_output().expect("its end");
        for mark in ["hold", "ready", "release"] {
            fs::remove_file(self.git.join(mark)).expect("removed");
        }
        let (report, exit) = document(&out);
        assert_eq!(exit, 0, "{report}");
        report
    }
}

fn why(report: &Value) -> &str {
    target(report, "t")["cache"]["why"]
        .as_str()
        .unwrap_or_default()
}

/// What a person sees who wrote nothing about inputs, from the first run to the next worktree.
fn a_pass_lives_as_long_as_the_files(project: &Project) {
    project.fresh_once("the first run");

    project.write("data/input.txt", "two");
    project.fresh("a tracked file changed");
    project.write("data/input.txt", "one");
    project.reused("the edit was undone");

    project.write("data/added.txt", "new");
    project.fresh("Git would add the file");
    fs::remove_file(project.root().join("data/added.txt")).expect("removed");
    project.reused("the file is gone");

    project.write("data/input.txt", "three");
    let before = project.ran();
    let report = project.run_held(|project| {
        project.write("data/input.txt", "four");
        project.write("data/input.txt", "three");
    });
    assert_eq!(project.ran(), before + 1, "{report}");
    assert!(why(&report).contains("`data/input.txt`"), "{report}");
    project.fresh_once("an edit undone during the run stored nothing");

    let report = {
        project.write("data/input.txt", "five");
        project.run_held(|project| project.write("data/added.txt", "new"))
    };
    assert!(why(&report).contains("`data/added.txt`"), "{report}");
    fs::remove_file(project.root().join("data/added.txt")).expect("removed");
    project.fresh_once("a file added during the run stored nothing");

    commit(project.root(), "the same files");
    project.reused("a commit changes no file");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    let before = project.ran();
    let report = project.run_in(&tree);
    assert_eq!(project.ran(), before, "another worktree: {report}");
}

#[test]
fn a_command_that_declares_nothing_reuses_its_pass_until_a_file_changes() {
    a_pass_lives_as_long_as_the_files(&Project::command(COMMAND));
}

#[test]
fn a_rust_target_that_declares_nothing_reuses_its_pass_until_a_file_changes() {
    a_pass_lives_as_long_as_the_files(&Project::rust(RUST));
}

/// The built-in default still reuses only a Rust target that declares its inputs.
#[test]
fn a_project_that_writes_nothing_about_reuse_runs_fresh_and_says_how_to_ask() {
    let silent = |config: &str| config.replace("[cache]\nreuse = true\n", "");
    for project in [
        Project::command(&silent(COMMAND)),
        Project::rust(&silent(RUST)),
    ] {
        project.fresh("the first run");
        let report = project.fresh("the second run");
        assert!(target(&report, "t")["reused"].is_null(), "{report}");
    }
}

#[test]
fn an_installed_package_misses_for_a_command_and_not_for_rust_and_a_built_file_for_both() {
    for (project, every) in [
        (Project::command(COMMAND), true),
        (Project::rust(RUST), false),
    ] {
        let ignore = "/target\n/node_modules\n/dist\n.env\n/report.xml\n";
        project.write(".gitignore", ignore);
        project.write("node_modules/.yarn-state.yml", "one");
        project.write("dist/app.js", "one");
        project.fresh_once("the first run");
        for (path, text, misses) in [
            ("node_modules/.yarn-state.yml", "two", every),
            // What lies in a package's own folder is the target's, whatever its language.
            ("dist/app.js", "two", true),
            ("report.xml", "<a/>", true),
            (".env", "KEY=1", true),
        ] {
            project.write(path, text);
            match misses {
                true => drop(project.fresh_once(path)),
                false => drop(project.reused(path)),
            }
        }
        fs::remove_dir_all(project.root().join("node_modules")).expect("removed");
        match every {
            true => drop(project.fresh("nothing is installed")),
            false => drop(project.reused("nothing is installed")),
        }
    }
}

/// fastgate learns nothing about outputs: a test that writes other bytes into an ignored file on
/// each run stores no pass and the report names the file. One that writes the same bytes does.
#[test]
fn a_run_that_rewrites_an_ignored_report_is_stored_only_with_the_same_bytes() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/target\n/report.xml\n");
    project.write("note", &format!("{NOTE}echo same > report.xml\n"));
    project.fresh("the report is new");
    project.fresh_once("the report has the same bytes");

    project.write("note", &format!("{NOTE}wc -l < 'GIT/ran' > report.xml\n"));
    for _ in 0..2 {
        let report = project.fresh("the report has other bytes each time");
        assert!(why(&report).contains("`report.xml`"), "{report}");
        assert!(why(&report).contains("[cache] exclude"), "{report}");
    }
    let config = COMMAND.replace("reuse = true", "reuse = true\nexclude = ['report.xml']");
    project.write("fastgate.toml", &config);
    project.fresh_once("the config takes the report out");
}

/// fastgate never opens a credential file, so one that nobody may read stops no reuse.
#[test]
fn an_unreadable_private_file_is_keyed_without_being_opened() {
    use std::os::unix::fs::PermissionsExt;
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/target\n.env\n");
    project.write(".env", "KEY=1");
    let env = project.root().join(".env");
    fs::set_permissions(&env, fs::Permissions::from_mode(0o0)).expect("a mode");
    project.fresh_once("the file cannot be opened");
}

/// A step that a target needs does not start when the target's pass is reused, and it needs no
/// `inputs`, because the key holds the whole checkout.
#[test]
fn a_step_starts_only_for_a_miss_and_need_not_say_what_it_reads() {
    let step = "needs = ['s']\n[step.s]\ncommand = ['sh', 'step']\n";
    let project = Project::command(&format!("{COMMAND}{step}"));
    project.write("step", "echo run >> 'GIT/steps'\n");
    let steps =
        || fs::read_to_string(project.git.join("steps")).map_or(0, |text| text.lines().count());
    project.fresh_once("the first run");
    assert_eq!(steps(), 1);
    project.write("step", "echo run >> 'GIT/steps'\n# edited\n");
    project.fresh_once("the step's script changed");
    assert_eq!(steps(), 2);
}

/// `declared` and `auto` never answer for each other.
#[test]
fn a_pass_of_declared_inputs_is_none_of_the_whole_checkout() {
    let project = Project::command(COMMAND);
    project.fresh_once("the whole checkout");
    let declared = format!("{COMMAND}cache-inputs = 'declared'\nreads = ['note']\n");
    project.write("fastgate.toml", &declared);
    project.fresh_once("the declared inputs");
    project.write("data/input.txt", "two");
    project.reused("nobody declared the file");
    project.write("fastgate.toml", COMMAND);
    project.fresh("the file counts again");
}

/// A Rust target looks at no ignored folder, so a person can ask which ones those are.
#[test]
fn why_names_the_ignored_folders_that_a_rust_target_does_not_look_at() {
    let project = Project::rust(RUST);
    project.write(".gitignore", "/target\n/web/\n");
    project.write("web/dist/app.js", "one");
    let report = project.fresh_once("the first run");
    let named = target(&report, "t")["cache"]["unwatched"].to_string();
    assert!(named.contains("\"web\""), "{report}");
    let out = project.sample.kept_command().args(["why", "t"]).output();
    let text = crate::common::stdout(&out.expect("the binary runs"));
    assert!(text.contains("web. If a test reads one"), "{text}");

    project.write("web/dist/app.js", "two");
    project.reused("nobody named the folder");
    let config = format!("{RUST}include-ignored = ['web/dist/**']\n");
    project.write("fastgate.toml", &config);
    let report = project.fresh_once("the config names the folder");
    let named = target(&report, "t")["cache"]["unwatched"].to_string();
    assert!(!named.contains("web"), "{report}");
    project.write("web/dist/app.js", "three");
    project.fresh_once("the folder was built again");
}

/// A project in a folder of its checkout also sees what lies beside the folder.
#[test]
fn a_new_file_outside_the_projects_folder_misses() {
    let project = Project::command(COMMAND);
    for name in ["fastgate.toml", "note"] {
        let text = fs::read_to_string(project.root().join(name)).expect("read");
        fs::remove_file(project.root().join(name)).expect("removed");
        project.write(&format!("app/{name}"), &text);
    }
    let app = project.root().join("app");
    let runs = |expected: usize, what: &str| {
        let before = project.ran();
        let report = project.run_in(&app);
        assert_eq!(project.ran() - before, expected, "{what}: {report}");
    };
    runs(1, "the first run");
    runs(0, "nothing changed");
    project.write("shared/new.txt", "one");
    runs(1, "a file beside the project's folder");
    runs(0, "nothing changed since");
}

/// A step writes its outputs on each run, so an output that Git lists counts by its content.
#[test]
fn a_listed_file_that_a_step_writes_again_stops_no_reuse() {
    let step = "needs = ['s']\n[step.s]\ncommand = ['sh', 'step']\noutputs = ['made.txt']\n";
    let project = Project::command(&format!("{COMMAND}{step}"));
    project.write("step", "cat made.in > made.txt\n");
    project.write("made.in", "one");
    project.fresh("the step makes the file");
    project.fresh_once("the step writes the same content");
    project.write("made.in", "two");
    let report = project.fresh("the step writes other content");
    assert!(why(&report).contains("`made.txt`"), "{report}");
    project.fresh_once("and then the same again");
}

/// What this is all for: a large tree that did not change is answered without reading its files.
#[test]
fn a_tree_of_45000_files_is_reused_without_reading_one_again() {
    let project = Project::command(COMMAND);
    for folder in 0..450 {
        let folder = project.root().join(format!("data/{folder}"));
        fs::create_dir(&folder).expect("a folder");
        for file in 0..100 {
            fs::write(folder.join(file.to_string()), "x").expect("a file");
        }
    }
    // A file this young may change again within its time stamp.
    std::thread::sleep(Duration::from_millis(2_100));
    let hashed = |report: &Value| report["counts"]["files_hashed"].as_u64();
    let first = project.fresh("the first run");
    assert!(hashed(&first) >= Some(45_000), "{first}");
    let second = project.reused("nothing changed");
    assert_eq!(hashed(&second), Some(0), "{second}");
}
