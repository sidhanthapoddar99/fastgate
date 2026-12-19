//! A project-wide boundary counts tracked and untracked inputs and the ignored state
//! its runner needs. Other projects can narrow the boundary to the paths they use.

mod budget;
mod explicit_reads;
mod hints;

pub(super) use hints::assert_hint;

use super::rust::project_with;
use crate::common::{Sample, commit, document, git, target};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// The fixture writer adds a project-wide boundary to these targets.
pub(super) const COMMAND: &str = "[target.t]\nrunner = 'command'\ncommand = ['sh', 'note']\n";
pub(super) const RUST: &str = "[target.t]\nrunner = 'rust'\nlib = true\n";

/// Adds a line to `GIT/ran`, then waits while `GIT/hold` is there and `GIT/release` is not.
pub(super) const NOTE: &str = "echo run >> 'GIT/ran'\nif [ -e 'GIT/hold' ]; then\n: > 'GIT/ready'\n\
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
pub(super) struct Project {
    pub(super) sample: Sample,
    pub(super) git: PathBuf,
    pub(super) capacity: Option<(&'static str, &'static str)>,
}

impl Project {
    pub(super) fn command(config: &str) -> Self {
        let project = Self::of(project_with(config, ""));
        project.write("note", NOTE);
        commit(project.root(), "the command");
        project
    }

    pub(super) fn rust(config: &str) -> Self {
        let project = Self::of(project_with(config, ""));
        project.write("src/lib.rs", CASE);
        commit(project.root(), "the case");
        project
    }

    /// A Rust package in the folder `app`, so nothing beside that folder is its own.
    pub(super) fn rust_in_app(config: &str) -> Self {
        let project = Self::rust(&format!("{config}manifest = 'app/Cargo.toml'\n"));
        fs::create_dir(project.root().join("app")).expect("a folder");
        for name in ["Cargo.toml", "Cargo.lock", "src"] {
            let at = project.root().join(name);
            fs::rename(at, project.root().join("app").join(name)).expect("moved");
        }
        commit(project.root(), "the package's folder");
        project
    }

    fn of(sample: Sample) -> Self {
        let git = sample.dir.path().join(".git");
        // The template's ignored settings are in the main checkout alone, so it would differ.
        fs::remove_dir_all(sample.dir.path().join(".fastgate-settings")).expect("removed");
        sample.write("data/input.txt", "one");
        Self {
            sample,
            git,
            capacity: None,
        }
    }

    pub(super) fn root(&self) -> &Path {
        self.sample.dir.path()
    }

    /// Writes a file that may name the folder of the notes.
    pub(super) fn write(&self, path: &str, text: &str) {
        let git = self.git.to_str().expect("a plain path");
        self.sample.write(path, &text.replace("GIT", git));
    }

    pub(super) fn configure(&self, text: &str) {
        super::commit_config(self.root(), text);
    }

    /// How often the test ran in any checkout.
    pub(super) fn ran(&self) -> usize {
        let notes = fs::read_to_string(self.git.join("ran"));
        notes.unwrap_or_default().lines().count()
    }

    pub(super) fn run_in(&self, folder: &Path) -> Value {
        let mut command = self.sample.kept_command();
        let out = command
            .envs(self.capacity)
            .current_dir(folder)
            .args(["run", "--json", "t"])
            .output();
        let (report, exit) = document(&out.expect("the binary runs"));
        assert_eq!(exit, 0, "{report}");
        report
    }

    /// One run that must start the test, and then one that must not.
    #[track_caller]
    pub(super) fn fresh_once(&self, what: &str) -> Value {
        let report = self.fresh(what);
        self.reused(what);
        report
    }

    #[track_caller]
    pub(super) fn fresh(&self, what: &str) -> Value {
        let before = self.ran();
        let report = self.run_in(self.root());
        assert_eq!(self.ran(), before + 1, "{what}: {report}");
        report
    }

    #[track_caller]
    pub(super) fn reused(&self, what: &str) -> Value {
        let before = self.ran();
        let report = self.run_in(self.root());
        assert_eq!(self.ran(), before, "{what}: {report}");
        assert!(!target(&report, "t")["reused"].is_null(), "{report}");
        report
    }

    /// One green run whose test is held until `change` is made, and its report.
    pub(super) fn run_held(&self, change: impl FnOnce(&Self)) -> Value {
        let (report, exit) = self.held(change);
        assert_eq!(exit, 0, "{report}");
        report
    }

    /// One run whose test is held until `change` is made, its report and its exit.
    pub(super) fn held(&self, change: impl FnOnce(&Self)) -> (Value, i32) {
        self.write(".git/hold", "");
        let child = self
            .sample
            .kept_command()
            .envs(self.capacity)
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
        document(&out)
    }
}

pub(super) fn why(report: &Value) -> &str {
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
fn a_command_with_a_project_boundary_reuses_its_pass_until_a_file_changes() {
    a_pass_lives_as_long_as_the_files(&Project::command(COMMAND));
}

#[test]
fn a_rust_target_with_a_project_boundary_reuses_its_pass_until_a_file_changes() {
    a_pass_lives_as_long_as_the_files(&Project::rust(RUST));
}

/// A committed target reuses its pass by default, and a person can turn that off for
/// a project or for one target.
#[test]
fn a_project_that_wants_no_reuse_says_so() {
    for config in [COMMAND, RUST] {
        let start = |config: &str| match config.contains("rust") {
            true => Project::rust(config),
            false => Project::command(config),
        };
        start(config).fresh_once("a project that writes nothing about reuse");
        for off in [
            format!("[cache]\nreuse = false\n{config}"),
            format!("{config}cache-inputs = 'never'\n"),
        ] {
            let project = start(&off);
            project.fresh("the first run");
            project.fresh("the second run");
        }
    }
}

#[test]
fn installed_packages_count_for_commands_and_unread_build_outputs_are_ignored() {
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
            // No build tool names this output and no test reads it.
            ("dist/app.js", "two", false),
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

/// fastgate learns nothing about outputs: a test that writes an ignored file on each run stores no
/// pass, because another program could have changed the file in the same moment. The report names
/// the file and the line that leaves it out. One that each run writes the same looks like one that
/// another program changed and put back, so no run of it stores a pass either.
#[test]
fn a_run_that_writes_an_ignored_report_stores_no_pass_until_the_config_leaves_it_out() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/target\n/report.xml\n");
    project.write("note", &format!("{NOTE}echo same > report.xml\n"));
    project.fresh("the report is new");
    for text in ["the second run wrote the same", "and the third"] {
        let report = project.fresh(text);
        assert!(
            why(&report).contains("holds what it held before"),
            "{report}"
        );
        assert_hint(why(&report), "report.xml");
    }
    project.write("note", &format!("{NOTE}wc -l < 'GIT/ran' > report.xml\n"));
    for text in ["another script", "another report"] {
        let report = project.fresh(text);
        assert!(why(&report).contains("`report.xml`"), "{report}");
        assert_hint(why(&report), "report.xml");
    }
    project.write(".fastignore", "/report.xml\n");
    commit(project.root(), "exclude the generated report");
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

/// A narrower boundary keeps its pass across an edit outside it. The old boundary still sees it.
#[test]
fn a_pass_of_a_smaller_boundary_does_not_answer_for_a_larger_one() {
    let project = Project::command(COMMAND);
    project.fresh_once("the whole checkout");
    let declared = format!(
        "[boundary.script]\npaths = ['note']\n{COMMAND}boundary = 'script'\ncache-inputs = 'declared'\nreads = ['note']\n"
    );
    project.configure(&declared);
    project.fresh_once("the declared inputs");
    project.write("data/input.txt", "two");
    project.reused("nobody declared the file");
    project.configure(COMMAND);
    project.fresh("the file counts again");
}

/// A Rust target looks at no ignored file outside its packages, so a person can ask for those.
#[test]
fn why_names_the_ignored_folders_and_files_that_a_rust_target_does_not_look_at() {
    let project = Project::rust_in_app(RUST);
    project.write(".gitignore", "target/\n/web/\n/local.json\n*.log\n");
    project.write("web/dist/app.js", "one");
    project.write("local.json", "one");
    project.write("run.log", "one");
    let report = project.fresh_once("the first run");
    let named = target(&report, "t")["cache"]["unwatched"].to_string();
    assert!(named.contains("\"local.json\",\"web\""), "{report}");
    assert!(!named.contains("run.log"), "{report}");
    let out = project.sample.kept_command().args(["why", "t"]).output();
    let text = crate::common::stdout(&out.expect("the binary runs"));
    assert!(
        text.contains("web. If a test reads one, name it in the target's `reads`"),
        "{text}"
    );

    project.write("web/dist/app.js", "two");
    project.reused("nobody named the folder");
    let config = crate::common::project_text(project.root().join("fastgate.toml")).expect("read");
    project.configure(&format!("{config}reads = ['web/dist/**']\n"));
    let report = project.fresh_once("the config names the folder");
    let named = target(&report, "t")["cache"]["unwatched"].to_string();
    assert!(!named.contains("web"), "{report}");
    project.write("web/dist/app.js", "three");
    project.fresh_once("the folder was built again");
}

/// The project's boundary is rooted in its own folder, even in a larger checkout.
#[test]
fn a_new_file_outside_the_projects_folder_keeps_the_pass() {
    let project = Project::command(COMMAND);
    for name in ["fastgate.toml", "note"] {
        let text = crate::common::project_text(project.root().join(name)).expect("read");
        fs::remove_file(project.root().join(name)).expect("removed");
        project.write(&format!("app/{name}"), &text);
    }
    fs::remove_dir_all(project.root().join(".fastgate")).expect("its boundaries moved too");
    commit(project.root(), "move the project below the checkout root");
    let app = project.root().join("app");
    let runs = |expected: usize, what: &str| {
        let before = project.ran();
        let report = project.run_in(&app);
        assert_eq!(project.ran() - before, expected, "{what}: {report}");
    };
    runs(1, "the first run");
    runs(0, "nothing changed");
    project.write("shared/new.txt", "one");
    runs(0, "a file beside the project's folder");
    project.write("app/new.txt", "one");
    runs(1, "a file inside the project's folder");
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

#[test]
fn ignored_output_new_at_the_end_is_absent_in_the_starting_key() {
    for (ignore, command) in [
        ("/state/\n", "mkdir state && echo output > state/log"),
        ("/state/\n", "mkdir state"),
        ("", "mkdir state"),
    ] {
        let project = Project::command(COMMAND);
        project.write(".gitignore", ignore);
        project.write(
            "note",
            &format!("{NOTE}test ! -d state || exit 1\n{command}\n"),
        );
        commit(project.root(), "write a report");
        let first = project.fresh("first command");
        assert!(why(&first).contains("pass was stored"), "{first}");
        let beside = tempfile::tempdir().unwrap();
        let other = beside.path().join("other");
        git(
            project.root(),
            &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
        );
        let doc = project.run_in(&other);
        assert!(!target(&doc, "t")["reused"].is_null(), "{doc}");
        assert_eq!(project.ran(), 1);
        let out = project
            .sample
            .kept_command()
            .args(["run", "--json", "t"])
            .output()
            .unwrap();
        let (doc, exit) = document(&out);
        assert_eq!(exit, 1, "{doc}");
    }
}

/// A concurrent writer is indistinguishable from a producer in this command.
/// The pass belongs to the absent start state, never to the changed checkout.
#[test]
fn ignored_output_created_by_another_writer_uses_the_start_key() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/generated/\n");
    let report = project.run_held(|p| p.write("generated/entry", "another writer"));
    assert!(why(&report).contains("pass was stored"), "{report}");
    project.fresh_once("the new input now exists");
    fs::remove_dir_all(project.root().join("generated")).unwrap();
    project.reused("back to the absent state");
}
