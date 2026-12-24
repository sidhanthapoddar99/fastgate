//! Cargo's full answer about the workspace, which a command asks for once. Its later processes and
//! later commands take that answer, but only while a new call would say the same: each change
//! here is one that Git does not show, so only the answer's own proof can see it.

use crate::common::busy::Busy;
use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{Sample, commit, document, fixture, write};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

const ONE: &str = "[gate]\nwithout = ['lint', 'typecheck']\n[boundary.sources]\npaths = ['**/*.rs']\n[target.t]\nboundary = 'sources'\nrunner = 'rust'\nbudget = '30s'\n";
const RUN: [&str; 4] = ["run", "--json", "--changed", "HEAD"];

/// `alpha` and `beta` below `crates`, which a member glob picks, and `outer` outside the checkout,
/// which `beta` uses. Git ignores the lock file, Cargo's config and each file named `local`. The
/// case of each crate notes its name, and Cargo its questions, in `tools`.
struct Project {
    sample: Sample,
    outside: tempfile::TempDir,
    tools: tempfile::TempDir,
    path: String,
}

impl Project {
    fn new(config: &str) -> Self {
        let tools = tempfile::tempdir().unwrap();
        let notes = tools.path().display();
        let body = format!(
            "if [ \"$1\" = -vV ] && [ -e '{notes}/other-cargo' ]; then echo another; exit; fi\n\
             [ \"$1\" != metadata ] || echo \"$*\" >> '{notes}/asked'"
        );
        let project = Self {
            path: fixture::cargo_shim(tools.path(), &body),
            sample: Sample::new(),
            outside: tempfile::tempdir().unwrap(),
            tools,
        };
        let root = project.root();
        write(root, "fastgate.toml", config);
        let ignored = "/target\n/Cargo.lock\n/.cargo/\nlocal*\n";
        write(root, ".gitignore", ignored);
        let workspace = "[workspace]\nresolver = '3'\nmembers = ['crates/*']\n";
        write(root, "Cargo.toml", workspace);
        write(root, ".cargo/config.toml", "[net]\nretry = 1\n");
        write_crate(project.outside.path(), "outer", "", "");
        let outer = project.outside.path().join("outer");
        let outer = format!(
            "[dependencies]\nouter = {{ path = '{}' }}\n",
            outer.display()
        );
        write_crate(root, "crates/alpha", "", "");
        write_crate(root, "crates/beta", &outer, "");
        for name in ["alpha", "beta"] {
            project.edit(name, "first");
        }
        generate_lockfile(root);
        commit(root, "two packages");
        project.edit("alpha", "edited");
        project
    }

    /// [`Self::new`], once its files are old enough that no call could have missed a change.
    fn quiet(config: &str) -> Self {
        let project = Self::new(config);
        std::thread::sleep(Duration::from_millis(2100));
        project
    }

    fn root(&self) -> &Path {
        self.sample.dir.path()
    }

    fn edit(&self, name: &str, comment: &str) {
        let ran = self.tools.path().join("ran");
        let case = format!(
            "#[test]\nfn {name}() {{\n    use std::io::Write;\n    let mut log = std::fs::\
             OpenOptions::new().create(true).append(true).open({ran:?}).unwrap();\n    \
             log.write_all(b\"{name}\\n\").unwrap();\n}}\n// {comment}\n"
        );
        write(self.root(), &format!("crates/{name}/src/lib.rs"), &case);
    }

    fn outer_manifest(&self) -> PathBuf {
        self.outside.path().join("outer/Cargo.toml")
    }

    fn noted(&self, name: &str) -> Vec<String> {
        let notes = fs::read_to_string(self.tools.path().join(name)).unwrap_or_default();
        notes.lines().map(str::to_owned).collect()
    }

    /// How many times Cargo was asked for its full answer.
    fn full_answers(&self) -> usize {
        let asked = self.noted("asked");
        asked
            .iter()
            .filter(|a| a.contains("--all-features"))
            .count()
    }

    /// How many times the runner asked Cargo for the workspace's own packages.
    fn runner_answers(&self) -> usize {
        let asked = self.noted("asked");
        let runner = |a: &&String| a.contains("--no-deps") && !a.contains("--offline");
        asked.iter().filter(runner).count()
    }

    /// The report and exit of a gate over the checkout's changes.
    fn gate(&self) -> (Value, i32) {
        document(&self.fastgate(&["gate", "--json"]).output().unwrap())
    }

    fn fastgate(&self, words: &[&str]) -> Command {
        let mut command = self.sample.kept_command();
        command.args(words).env("PATH", &self.path);
        // A gate's one grant must fund a Rust case.
        command.env("FG_TEST_COLD_MEMORY_MIB", "2048");
        command
    }

    /// The report and exit of fastgate with `words`, when `change` happens while it waits.
    fn waits(&self, words: &[&str], change: impl FnOnce()) -> (Value, i32) {
        let busy = Busy::new(&self.sample);
        let (run, _) = busy.waiting_for(&mut self.fastgate(words));
        assert_eq!(self.full_answers(), 1, "the starter asks");
        change();
        busy.free();
        document(&run.wait_with_output().unwrap())
    }
}

/// Whether a run that waited while `change` happened asks Cargo again.
#[track_caller]
fn asks_again(change: impl FnOnce(&Project)) {
    let project = Project::quiet(ONE);
    let (report, _) = project.waits(&RUN, || change(&project));
    assert_eq!(project.full_answers(), 2, "{report}");
}

/// Writes the same bytes again, which is an edit to whoever looks at the file's times.
fn touch(path: &Path) {
    let bytes = fs::read(path).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn a_later_command_takes_the_full_answer_until_a_file_it_rests_on_changes() {
    let project = Project::quiet(ONE);
    let (report, exit) = project.waits(&RUN, || {});
    assert_eq!((exit, project.full_answers()), (0, 1), "{report}");
    assert_eq!(project.noted("ran"), ["alpha"], "{report}");
    project.edit("alpha", "edited again");
    let (report, exit) = project.gate();
    assert_eq!(
        (exit, project.full_answers()),
        (0, 1),
        "a source edit: {report}"
    );
    assert_eq!(project.noted("ran"), ["alpha", "alpha"], "{report}");
    touch(&project.root().join("Cargo.lock"));
    project.edit("alpha", "edited once more");
    // Old enough again that the new answer is kept, so the gate asks once.
    std::thread::sleep(Duration::from_millis(2100));
    let (report, exit) = project.gate();
    assert_eq!(
        (exit, project.full_answers()),
        (0, 2),
        "a lock file: {report}"
    );
}

#[test]
fn a_later_run_takes_its_runners_answer_until_a_file_it_rests_on_changes() {
    let project = Project::quiet(ONE);
    let (report, exit) = project.waits(&RUN, || {});
    assert_eq!((exit, project.runner_answers()), (0, 1), "{report}");
    project.edit("alpha", "edited again");
    let (report, exit) = project.gate();
    assert_eq!(
        (exit, project.runner_answers()),
        (0, 1),
        "a source edit: {report}"
    );
    write(
        project.root(),
        "crates/alpha/tests/new.rs",
        "#[test]\nfn new() {}\n",
    );
    let (report, exit) = project.gate();
    assert_eq!(
        (exit, project.runner_answers()),
        (0, 2),
        "a new target: {report}"
    );
}

#[test]
fn every_worker_of_a_run_takes_the_answer() {
    let other =
        "[target.u]\nboundary = 'sources'\nrunner = 'rust'\nparallel = false\nbudget = '30s'\n";
    let project = Project::quiet(&format!("{ONE}{other}"));
    let (report, exit) = project.waits(&RUN, || {});
    assert_eq!((exit, project.full_answers()), (0, 1), "{report}");
    assert_eq!(project.noted("ran"), ["alpha", "alpha"], "{report}");
}

/// The edit makes `beta` use `alpha` through `outer`, so the starter's selection is too small.
#[test]
fn a_manifest_edit_that_widens_the_selection_during_the_wait_is_seen() {
    let project = Project::quiet(ONE);
    let (report, exit) = project.waits(&RUN, || {
        let alpha = project.root().join("crates/alpha");
        let uses = format!(
            "[dependencies]\nalpha = {{ path = '{}' }}\n",
            alpha.display()
        );
        write_crate(project.outside.path(), "outer", &uses, "");
        generate_lockfile(project.root());
    });
    assert_eq!((exit, project.full_answers()), (3, 2), "{report}");
    assert!(project.noted("ran").is_empty(), "{report}");
}

#[test]
fn a_manifest_outside_the_checkout_asks_again() {
    asks_again(|project| touch(&project.outer_manifest()));
}

#[test]
fn a_lock_file_that_changed_during_the_wait_asks_again() {
    asks_again(|project| touch(&project.root().join("Cargo.lock")));
}

#[test]
fn a_cargo_config_that_went_or_appeared_during_the_wait_asks_again() {
    asks_again(|project| fs::remove_file(project.root().join(".cargo/config.toml")).unwrap());
    asks_again(|project| write(project.root(), ".cargo/config", ""));
}

#[test]
fn a_member_folder_that_appeared_during_the_wait_asks_again() {
    asks_again(|project| write_crate(project.root(), "crates/local", "", ""));
}

#[test]
fn a_target_file_that_appeared_during_the_wait_asks_again() {
    asks_again(|project| write(project.root(), "crates/beta/tests/local.rs", ""));
}

#[test]
fn another_cargo_after_the_wait_is_asked_itself() {
    asks_again(|project| write(project.tools.path(), "other-cargo", ""));
}

/// Cargo may have read the manifest as it was before its last change.
#[test]
fn an_answer_is_not_kept_when_a_manifest_may_have_changed_under_the_call() {
    let project = Project::quiet(ONE);
    let manifest = fs::File::options()
        .write(true)
        .open(project.outer_manifest());
    let soon = SystemTime::now() + Duration::from_secs(3600);
    manifest.unwrap().set_modified(soon).unwrap();
    let (report, exit) = project.waits(&RUN, || {});
    assert_eq!((exit, project.full_answers()), (0, 2), "{report}");
}

/// The answer still holds, and the selection is made from the files as they are now.
#[test]
fn a_source_edit_during_the_wait_is_seen_with_the_answer_kept() {
    let project = Project::quiet(ONE);
    let (report, exit) = project.waits(&RUN, || project.edit("beta", "edited"));
    assert_eq!((exit, project.full_answers()), (3, 1), "{report}");
    assert!(project.noted("ran").is_empty(), "{report}");
}
