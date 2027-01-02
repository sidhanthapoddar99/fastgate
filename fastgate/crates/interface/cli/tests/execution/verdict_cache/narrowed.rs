//! A Rust target that `run --changed` and `gate` narrow to the packages an edit reaches. The same
//! edit a second time starts nothing, and a pass of some packages answers for those alone.

use super::whole::why;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::kinds::kind;
use crate::common::{Sample, assert_json_exit, assert_reused, commit, document, git, target};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod features;
#[cfg(unix)]
mod late;
#[cfg(unix)]
mod recipes;

/// The project's own settings.
const SETTINGS: &str = "gate: { without: [lint, typecheck] }\n";
/// The boundary `app` of both packages, with its one check. A line at the end belongs to that.
const APP: &str = "\
language: rust
paths: ['**/*.rs', '**/Cargo.toml']
lint: false
format: false
typecheck: false
test:
  unit:
    case-limit: 30s
";
const CHECK: &str = "app.unit";
const CHANGED: [&str; 2] = ["--changed", "HEAD"];
const WHOLE: [&str; 1] = [CHECK];

/// `alpha` and `beta`, which do not depend on each other. The case of each notes every time that it
/// runs in the main checkout's `.git`, and fails while `fail-<name>` is there.
struct Project {
    sample: Sample,
    git: PathBuf,
}

impl Project {
    fn new(app: &str) -> Self {
        Self::with_config(&[("fastgate.yaml", SETTINGS), ("boundaries/app.yaml", app)])
    }

    fn with_config(config: &[(&str, &str)]) -> Self {
        Self::of(config, &["alpha", "beta"])
    }

    fn of(config: &[(&str, &str)], packages: &[&str]) -> Self {
        let sample = Sample::new();
        let root = sample.dir.path();
        sample.config(config);
        // The template's ignored settings are in the main checkout alone, so it would differ.
        fs::remove_dir_all(root.join(".fastgate-settings")).expect("removed");
        sample.write(".gitignore", "/target\n");
        let crates: Vec<_> = packages.iter().map(|name| (*name, "", "")).collect();
        write_workspace(root, &crates);
        let project = Self {
            git: root.join(".git"),
            sample,
        };
        for name in packages {
            project.edit(name, "first");
        }
        generate_lockfile(project.root());
        commit(project.root(), "the packages");
        project
    }

    fn root(&self) -> &Path {
        self.sample.dir.path()
    }

    /// Gives `name` the content that `comment` names.
    fn edit(&self, name: &str, comment: &str) {
        self.edit_in(self.root(), name, comment);
    }

    fn edit_in(&self, root: &Path, name: &str, comment: &str) {
        let git = self.git.to_str().expect("a plain path");
        let case = format!(
            "#[test]\nfn {name}() {{\n    use std::io::Write;\n    let mut log = std::fs::\
             OpenOptions::new().create(true).append(true).open(\"{git}/ran\").unwrap();\n    \
             log.write_all(b\"{name}\\n\").unwrap();\n    \
             assert!(!std::path::Path::new(\"{git}/fail-{name}\").exists());\n}}\n// {comment}\n"
        );
        fs::write(root.join(name).join("src/lib.rs"), case).expect("a source file");
    }

    fn ran(&self) -> Vec<String> {
        let notes = fs::read_to_string(self.git.join("ran"));
        let mut names: Vec<_> = notes
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect();
        names.sort_unstable();
        let _ = fs::remove_file(self.git.join("ran"));
        names
    }

    /// fastgate in `folder`, with the same variables each time, because a key holds each of them.
    fn fastgate(&self, folder: &Path) -> Command {
        let mut command = self.sample.kept_command();
        // Only a file that is there draws a check.
        command.env("FG_TEST_DRAW_SAMPLES", self.draw());
        // A gate's one grant must fund a Rust case.
        command.env("FG_TEST_COLD_MEMORY_MIB", "2048");
        // A shell names the folder it runs in.
        command.current_dir(folder).env("PWD", folder);
        command
    }

    /// Outside the checkout, so its path is the same text in each worktree.
    fn draw(&self) -> PathBuf {
        self.sample.home.path().join("draw")
    }

    /// The report of `fastgate run` with `words` in `folder`, which ends with `exit` after the cases
    /// `fresh` ran.
    #[track_caller]
    fn run_in(&self, folder: &Path, words: &[&str], (exit, fresh): (i32, &[&str])) -> Value {
        let mut command = self.fastgate(folder);
        let out = command
            .args(["run", "--only", "tests", "--json"])
            .args(words)
            .output();
        let (report, ended) = document(&out.expect("the binary runs"));
        assert_eq!(ended, exit, "{report}");
        assert_eq!(self.ran(), fresh, "{words:?}: {report}");
        report
    }

    #[track_caller]
    fn run(&self, words: &[&str], fresh: &[&str]) -> Value {
        self.run_in(self.root(), words, (0, fresh))
    }

    /// The narrowed run starts nothing, and its note says `part`.
    #[track_caller]
    fn reused(&self, words: &[&str], part: &str) -> Value {
        let report = self.run(words, &[]);
        assert_reused(&report, &[CHECK]);
        assert!(why(&report).contains(part), "{part}: {report}");
        report
    }

    /// The test rung of a gate that ends green after the cases `fresh` ran.
    #[track_caller]
    fn gate(&self, fresh: &[&str]) -> Value {
        let mut command = self.fastgate(self.root());
        let report = assert_json_exit(
            &command
                .args(["run", "--delta", "HEAD", "--json"])
                .output()
                .unwrap(),
            0,
        );
        assert_eq!(self.ran(), fresh, "{report}");
        kind(&report, "tests").clone()
    }

    fn fail_alpha(&self, fails: bool) {
        let mark = self.git.join("fail-alpha");
        match fails {
            true => fs::write(mark, "").expect("a mark"),
            false => fs::remove_file(mark).expect("the mark"),
        }
    }

    fn draw_checks(&self, drawn: bool) {
        match drawn {
            true => fs::write(self.draw(), "").expect("a mark"),
            false => fs::remove_file(self.draw()).expect("the mark"),
        }
    }
}

const ALPHA: &str = "a verified pass of the packages that the change reaches (alpha) alone";

#[test]
fn the_same_edit_a_second_time_starts_nothing() {
    let project = Project::new(APP);
    project.edit("alpha", "edited");
    let first = project.run(&CHANGED, &["alpha"]);
    assert_eq!(target(&first, CHECK)["rust_build"], "alone", "{first}");
    assert!(why(&first).contains("no matching verified pass of the packages"));
    assert!(
        why(&first).ends_with("a verified pass of that part alone was stored"),
        "{first}"
    );
    let second = project.reused(&CHANGED, ALPHA);
    assert_eq!(target(&second, CHECK)["reused"]["passed"], 1, "{second}");

    let mut command = project.sample.kept_command();
    let said = command
        .args(["why", CHECK])
        .output()
        .expect("the binary runs");
    let said = String::from_utf8(said.stdout).expect("text");
    assert!(
        said.contains(ALPHA) && said.contains("not of the whole target"),
        "{said}"
    );

    // The same edit in another worktree.
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    git(project.root(), &["worktree", "add", "-q", "--detach", path]);
    project.edit_in(&tree, "alpha", "edited");
    let there = project.run_in(&tree, &CHANGED, (0, &[]));
    assert_reused(&there, &[CHECK]);

    project.run(&["--no-cache", "--changed", "HEAD"], &["alpha"]);
    project.edit("alpha", "edited again");
    project.run(&CHANGED, &["alpha"]);
    project.edit("alpha", "edited");
    project.reused(&CHANGED, ALPHA);

    // The folder that a run starts in is no part of what a test sees.
    let below = project.root().join("alpha/src");
    project.run(&WHOLE, &["alpha", "beta"]);
    assert_reused(&project.run_in(&below, &WHOLE, (0, &[])), &[CHECK]);
    // The build folder holds the whole build now, so a narrowed run takes its tests from there, and
    // its pass is stored by that build.
    project.edit("alpha", "edited below");
    let narrowed = project.run_in(&below, &CHANGED, (0, &["alpha"]));
    assert_eq!(
        target(&narrowed, CHECK)["rust_build"],
        "whole",
        "{narrowed}"
    );
    project.reused(&CHANGED, ALPHA);
}

#[test]
fn a_second_gate_of_the_same_edit_starts_nothing() {
    let project = Project::new(APP);
    project.edit("alpha", "edited");
    let first = project.gate(&["alpha"]);
    assert!(target(&first, CHECK)["reused"].is_null(), "{first}");
    let second = project.gate(&[]);
    assert_reused(&second, &[CHECK]);
    assert!(why(&second).contains(ALPHA), "{second}");
}

#[test]
fn a_pass_of_the_whole_target_answers_a_narrowed_run() {
    let project = Project::new(APP);
    project.edit("alpha", "edited");
    project.run(&WHOLE, &["alpha", "beta"]);
    let covers = "a verified pass of the whole target, which covers the packages that the change \
                  reaches (alpha)";
    project.reused(&CHANGED, covers);
    let gate = project.gate(&[]);
    assert!(why(&gate).contains(covers), "{gate}");
    // Two cases cannot be checked by one, so a run that checks passes leaves this one alone.
    project.draw_checks(true);
    project.reused(&CHANGED, covers);
    project.draw_checks(false);
    let whole = project.reused(&WHOLE, "match a verified pass");
    assert_eq!(target(&whole, CHECK)["reused"]["passed"], 2, "{whole}");
}

/// The files are the same each time. Only what the run asks for differs. A change that reaches every
/// package asks for the whole check, so there is a third one.
#[test]
fn a_pass_of_some_packages_answers_no_other_question() {
    let config = [("fastgate.yaml", SETTINGS), ("boundaries/app.yaml", APP)];
    let new = || Project::of(&config, &["alpha", "beta", "gamma"]);
    let project = new();
    project.edit("beta", "committed");
    commit(project.root(), "beta");
    project.edit("alpha", "edited");
    let since = ["--changed", "HEAD~1"];
    project.run(&CHANGED, &["alpha"]);
    project.run(&since, &["alpha", "beta"]);
    project.run(&WHOLE, &["alpha", "beta", "gamma"]);

    let project = new();
    project.edit("alpha", "edited");
    project.run(&CHANGED, &["alpha"]);
    project.edit("beta", "edited");
    project.run(&CHANGED, &["alpha", "beta"]);
    project.reused(&CHANGED, "(alpha, beta) alone");
    project.edit("beta", "first");
    project.reused(&CHANGED, ALPHA);
}

#[test]
fn a_red_run_stores_nothing_and_a_filtered_one_nothing_for_the_part() {
    let project = Project::new(APP);
    project.edit("alpha", "edited");
    project.fail_alpha(true);
    for _ in 0..2 {
        // Nothing is recorded by default, so the failing case runs once.
        project.run_in(project.root(), &CHANGED, (1, &["alpha"]));
    }
    project.fail_alpha(false);
    for ran in [&["alpha"][..], &[]] {
        project.run(&["--changed", "HEAD", "--filter", "alpha"], ran);
    }
    project.run(&CHANGED, &["alpha"]);
    project.reused(&CHANGED, ALPHA);

    let never = Project::new(&format!("{APP}    reuse: false\n"));
    never.edit("alpha", "edited");
    for _ in 0..2 {
        never.run(&CHANGED, &["alpha"]);
    }
}

/// The whole target or an uncached run fails over the same files, so the part's earlier pass no
/// longer answers. A later one does, and so does one of the whole target.
#[test]
fn a_failure_over_the_same_files_takes_the_pass_of_a_part() {
    let uncached = ["--changed", "HEAD", "--no-cache"];
    for (red, ran) in [
        (&WHOLE[..], &["alpha", "beta"][..]),
        (&uncached, &["alpha"]),
    ] {
        let project = Project::new(APP);
        project.edit("alpha", "edited");
        project.run(&CHANGED, &["alpha"]);
        project.reused(&CHANGED, ALPHA);
        project.fail_alpha(true);
        project.run_in(project.root(), red, (1, ran));
        project.run_in(project.root(), &CHANGED, (1, &["alpha"]));
        project.fail_alpha(false);
        project.run(&CHANGED, &["alpha"]);
        project.reused(&CHANGED, ALPHA);
        project.run(&WHOLE, &["alpha", "beta"]);
        project.reused(&CHANGED, "of the whole target, which covers");
    }
}

/// An edit of one file in `tests/` runs that file alone, which is less than its package.
#[test]
fn a_pass_of_one_test_file_does_not_answer_its_package() {
    let project = Project::new(APP);
    let file = |comment: &str| {
        let git = project.git.to_str().expect("a plain path");
        let case = format!(
            "#[test]\nfn it() {{\n    use std::io::Write;\n    let mut log = std::fs::OpenOptions\
             ::new().create(true).append(true).open(\"{git}/ran\").unwrap();\n    \
             log.write_all(b\"it\\n\").unwrap();\n}}\n// {comment}\n"
        );
        project.sample.write("alpha/tests/it.rs", &case);
    };
    file("first");
    commit(project.root(), "a test file");
    file("edited");
    project.run(&CHANGED, &["it"]);
    project.reused(&CHANGED, "a verified pass of the test `it` of alpha alone");
    // The files stay the same. Since the commit before, the whole package changed.
    let file = project.root().join("alpha/src/lib.rs");
    let text = fs::read_to_string(&file).expect("the library");
    project.edit("alpha", "another");
    commit(project.root(), "the library and the test file");
    fs::write(&file, text).expect("the library as it was");
    project.run(&CHANGED, &["alpha", "it"]);
}

/// A test can read a file of a package that its own one does not depend on. The declaration of a
/// target speaks of all its packages, so such a file is an input of a part too.
#[test]
fn a_part_rests_on_the_files_of_the_whole_target() {
    let project = Project::new(&format!("{APP}    reads: [beta/data.txt]\n"));
    project.edit("alpha", "edited");
    project.run(&CHANGED, &["alpha"]);
    project.reused(&CHANGED, ALPHA);
    project.sample.write("beta/data.txt", "read by alpha");
    git(project.root(), &["add", "beta/data.txt"]);
    git(project.root(), &["commit", "-qm", "data", "beta/data.txt"]);
    project.run(&CHANGED, &["alpha"]);
    project.reused(&CHANGED, ALPHA);
}

#[test]
fn a_project_that_keeps_whole_passes_alone_stores_none_of_a_part() {
    let project = Project::with_config(&[
        ("fastgate.yaml", "checks: { reuse: whole }\n"),
        ("boundaries/app.yaml", APP),
    ]);
    project.edit("alpha", "edited");
    for _ in 0..2 {
        let report = project.run(&CHANGED, &["alpha"]);
        assert!(why(&report).contains("no part keeps a pass"), "{report}");
    }
    project.run(&WHOLE, &["alpha", "beta"]);
    project.reused(&CHANGED, "of the whole target, which covers");
}

#[test]
fn a_check_of_a_narrowed_pass_runs_it_again_and_deletes_one_that_was_wrong() {
    let project = Project::new(APP);
    project.edit("alpha", "edited");
    project.run(&CHANGED, &["alpha"]);
    project.draw_checks(true);
    let held = project.run(&CHANGED, &["alpha"]);
    assert_eq!(target(&held, CHECK)["cache"]["state"], "sampled", "{held}");
    assert!(!held.to_string().contains("FG6037"), "{held}");
    project.fail_alpha(true);
    let wrong = project.run_in(project.root(), &CHANGED, (1, &["alpha"]));
    assert!(wrong.to_string().contains("FG6037"), "{wrong}");
    project.fail_alpha(false);
    project.draw_checks(false);
    project.run(&CHANGED, &["alpha"]);
}

/// Another target of the run writes a file of the narrowed one after its pass answered.
#[test]
fn a_narrowed_pass_whose_files_moved_during_the_run_is_taken_back() {
    // It uses the packages, so an edit of them selects it too.
    let writer = "paths: [write]\nuses: [app]\ncustom:\n  \
                  writer: { type: test, run: [sh, write], reuse: false }\n";
    let project = Project::with_config(&[
        ("fastgate.yaml", SETTINGS),
        ("boundaries/app.yaml", APP),
        ("boundaries/script.yaml", writer),
    ]);
    let write = "if [ -e .git/move ]; then echo '// moved' >> alpha/src/lib.rs; fi\n";
    project.sample.write("write", write);
    commit(project.root(), "the writer");
    project.edit("alpha", "edited");
    project.run(&CHANGED, &["alpha"]);
    // The writer runs each time, so a worker starts beside the answered target.
    for report in [project.run(&CHANGED, &[]), project.gate(&[])] {
        assert_reused(&report, &[CHECK]);
        assert!(
            target(&report, "script.writer")["reused"].is_null(),
            "{report}"
        );
    }

    let moves = project.git.join("move");
    fs::write(&moves, "").expect("a mark");
    let moved = project.run_in(project.root(), &CHANGED, (3, &[]));
    assert!(moved.to_string().contains("FG6036"), "{moved}");
    assert_ne!(target(&moved, CHECK)["status"], "passed", "{moved}");
    fs::remove_file(&moves).expect("the mark");
    project.edit("alpha", "edited");
    project.run(&CHANGED, &["alpha"]);
}

/// The edit reaches `alpha` alone, and a test of `beta` opens an ignored file that moved too. Git
/// does not show that file, so the target runs whole.
#[test]
fn an_ignored_file_that_moved_beside_the_edit_ends_the_narrowing() {
    let project = Project::new(&APP.replace("'**/*.rs'", "'**/*.rs', 'data/**'"));
    project.sample.write(".gitignore", "/target\n/data/\n");
    project.sample.write("data/opened", "A");
    let opens = "opens\n#[test]\nfn opens() {\n    \
                 assert!(!std::fs::read(\"../data/opened\").unwrap().is_empty());\n}";
    project.edit("beta", opens);
    commit(project.root(), "a test that opens an ignored file");
    project.run(&WHOLE, &["alpha", "beta"]);
    let named = [CHECK, "--changed", "HEAD"];
    for (index, words) in [&CHANGED[..], &named].into_iter().enumerate() {
        project.edit("alpha", &format!("edit {index}"));
        project.run(words, &["alpha"]);
        project.edit("alpha", &format!("edit {index}, with the file"));
        project.sample.write("data/opened", &format!("B{index}"));
        project.run(words, &["alpha", "beta"]);
    }
}

/// A pass of `alpha` alone says nothing of what the build of `beta` read, so that stays on record.
#[test]
fn a_narrowed_pass_keeps_what_the_rest_of_its_target_counts() {
    let project = Project::new(APP);
    project.sample.write(".gitignore", "/target\n/data/\n");
    project.sample.write("data/made", "A");
    let reads = "reads\nconst _: &str = include_str!(\"../../data/made\");";
    project.edit("beta", reads);
    commit(project.root(), "a package that compiles in an ignored file");
    project.run(&WHOLE, &["alpha", "beta"]);
    project.edit("alpha", "edited");
    project.run(&CHANGED, &["alpha"]);
    project.sample.write("data/made", "B");
    project.run(&CHANGED, &["alpha", "beta"]);
}

/// In a checkout where the target never passed as a whole, the pass of `alpha` alone is the first,
/// from a build of its own. It hides no edit to the ignored file that the build of `beta` read in
/// another checkout.
#[test]
fn the_first_pass_of_a_part_in_a_checkout_hides_no_edit_to_the_rest() {
    let project = Project::new(APP);
    project.sample.write(".gitignore", "/target\n/data/\n");
    let data = |root: &Path| {
        fs::create_dir_all(root.join("data/more")).expect("a folder");
        for name in ["alpha", "beta", "more/one"] {
            fs::write(root.join("data").join(name), "A").expect("an ignored file");
        }
    };
    data(project.root());
    for name in ["alpha", "beta"] {
        // Only the compiler tells what this path is.
        let path = format!("concat!(\"../../data/\", \"{name}\")");
        let reads = format!("reads\nconst _: &str = include_str!({path});");
        project.edit(name, &reads);
    }
    let script = r#"fn main() { println!("cargo:rerun-if-changed=../data/more"); }"#;
    project.sample.write("beta/build.rs", script);
    commit(project.root(), "packages that build from ignored files");
    project.run(&WHOLE, &["alpha", "beta"]);
    for own in ["data/beta", "data/more/one"] {
        let cache = project.sample.home.path().join("fastgate/cache");
        for project in fs::read_dir(cache).expect("the projects") {
            // A restart empties a build folder that lies in memory.
            let builds = project.expect("a project").path().join("builds");
            fs::remove_dir_all(builds).expect("the builds");
        }
        let beside = tempfile::tempdir().expect("a folder");
        let tree = beside.path().join("linked");
        let path = tree.to_str().expect("a plain path");
        git(project.root(), &["worktree", "add", "-q", "--detach", path]);
        data(&tree);
        let source = tree.join("alpha/src/lib.rs");
        let edited = fs::read_to_string(&source).expect("a source file") + "// " + own;
        fs::write(&source, edited).expect("the edit");
        let first = project.run_in(&tree, &CHANGED, (0, &["alpha"]));
        assert_eq!(target(&first, CHECK)["rust_build"], "alone", "{first}");
        commit(&tree, "the edit");
        let none = project.run_in(&tree, &CHANGED, (0, &[]));
        assert_eq!(none["no_work"], "nothing_changed", "{none}");
        fs::write(tree.join(own), "B").expect("the edit");
        project.run_in(&tree, &CHANGED, (0, &["alpha", "beta"]));
    }
}

#[test]
fn only_a_previous_pass_of_this_case_on_these_inputs_is_named() {
    let config = [("fastgate.yaml", SETTINGS), ("boundaries/app.yaml", APP)];
    let project = Project::of(&config, &["alpha"]);
    project.run(&WHOLE, &["alpha"]);
    project.draw_checks(true);
    project.fail_alpha(true);
    let red = || project.run_in(project.root(), &WHOLE, (1, &["alpha"]));
    let failed = red();
    let hint = failed["previous_pass"].as_str().unwrap_or_default();
    assert!(
        hint.contains("alpha") && hint.contains("passed before"),
        "{failed}"
    );
    let advice = crate::common::stdout(&project.sample.run(&["improve"]));
    assert!(
        advice.lines().any(|line| {
            line.contains("alpha alpha") && !line.contains("red and green in the same state")
        }),
        "{advice}"
    );
    project.edit("alpha", "a different input");
    let changed = red();
    assert!(changed["previous_pass"].is_null(), "{changed}");
}
