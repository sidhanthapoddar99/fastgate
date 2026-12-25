//! A command reuses a pass, also one for each file, with the wrapper around it in the key.

use super::*;
use crate::common::assert_json_exit;
use crate::common::manager::Manager;

mod parts;
mod waits;
mod wraps;

/// A project whose commands each add a line to a file of their own name in `.git`, which no
/// snapshot lists.
struct Project(Fixture);

impl Project {
    fn new(suite: &str) -> Self {
        Self::with_settings("", suite)
    }

    /// The project with `settings` for all of it.
    fn with_settings(settings: &str, suite: &str) -> Self {
        let project = Self(Fixture::new());
        project.0.settings(settings, suite);
        project.0.write("note", "echo run >> .git/ran-$1\n");
        for file in ["files/a.txt", "files/b.txt"] {
            project.0.write(file, "one");
        }
        project
    }

    fn run(&self, exit: i32) -> Value {
        let out = self.0.invoke(&["run", "--cache", "--json", CHECK], "one");
        assert_json_exit(&out, exit)
    }

    /// How often the command `name` ran.
    fn ran(&self, name: &str) -> usize {
        fs::read_to_string(self.0.root().join(".git").join(format!("ran-{name}")))
            .unwrap_or_default()
            .lines()
            .count()
    }

    /// Runs the target until its pass is stored, and checks that the next run reuses it.
    fn prime(&self) {
        self.run(0);
        let report = self.run(0);
        assert_reused(&report, &[CHECK]);
    }
}

/// A line at the end belongs to the check, here and in the texts below.
const COMMAND: &str = "\
paths: [note]
custom:
  t:
    type: test
    run: [sh, note, t]
    reads: [note]
";

/// What adds a second check to [`COMMAND`].
const SECOND: &str = "  u:
    type: test
    run: [sh, note, u]
    reads: [note]
";
const BOTH: [&str; 2] = [CHECK, "suite.u"];

const PER_FILE: &str = "\
paths: [note]
custom:
  t:
    type: test
    each: ['files/*.txt']
    run: [sh, note, t, '{file}']
    reads: [note]
";

/// Both checks, each with the line `more`.
fn two(more: &str) -> String {
    format!("{COMMAND}{more}{SECOND}{more}")
}

/// The line that starts a check under `manager`.
fn under(manager: &Manager) -> String {
    format!("    {}\n", manager.wrap())
}

#[test]
fn a_command_without_a_report_is_proved_by_its_exit_alone() {
    let project = Project::new(COMMAND);
    project.prime();
    assert_eq!(project.ran("t"), 1);
    project.0.write("note", "echo run >> .git/ran-$1\nexit 1\n");
    for _ in 0..2 {
        let report = project.run(1);
        assert!(report["targets"][0]["reused"].is_null(), "{report}");
    }
    assert_eq!(project.ran("t"), 3);
}

#[test]
fn a_command_reuses_unless_the_project_or_the_target_says_no() {
    let reuse = |word: &str| format!("checks: {{ reuse: {word} }}\n");
    let never = format!("{COMMAND}    reuse: false\n");
    let mut wrong = Vec::new();
    for (settings, suite, runs) in [
        (String::new(), COMMAND, 1),
        (reuse("true"), COMMAND, 1),
        (reuse("whole"), COMMAND, 1),
        (reuse("false"), COMMAND, 2),
        (String::new(), &never, 2),
    ] {
        let project = Project::with_settings(&settings, suite);
        for _ in 0..2 {
            let out = project.0.invoke(&["run", "--json", CHECK], "one");
            assert_json_exit(&out, 0);
        }
        let ran = project.ran("t");
        if ran != runs {
            wrong.push(format!("ran {ran} times: {settings:?} {suite:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("; "));
}

#[test]
fn a_per_file_target_reuses_its_pass_until_one_of_its_files_changes() {
    let project = Project::new(PER_FILE);
    // The runner starts a command for each file that Git tracks.
    project.0.git(&["add", "."]);
    project.prime();
    assert_eq!(project.ran("t"), 2);
    project.0.write("files/b.txt", "two");
    project.run(0);
    assert_eq!(project.ran("t"), 4);
    project.0.write("files/c.txt", "new");
    project.0.git(&["add", "."]);
    project.run(0);
    assert_eq!(project.ran("t"), 7);
}

#[test]
fn a_changed_wrapper_misses() {
    let project = Project::new(&format!("{COMMAND}    wrap: [env]\n"));
    project.prime();
    let wrapped = format!("{COMMAND}    wrap: [env, WRAPPED=1]\n");
    project.0.configure(&wrapped);
    assert_moved(&project.run(0), CHECK, "action");
    assert_eq!(project.ran("t"), 2);
}

#[test]
fn another_interpreter_first_on_the_search_path_misses() {
    let mut project = Project::new(&COMMAND.replace("[sh, note, t]", "[./tool, t]"));
    write_script(
        &project.0.root().join("tool"),
        "#!/usr/bin/env fixture-sh\necho run >> .git/ran-$1\n",
    );
    let folders = ["first", "second"].map(|name| project.0.root().join(".git").join(name));
    for folder in &folders {
        fs::create_dir(folder).unwrap();
    }
    let interpreter = |folder: &Path, note: &str| {
        let text = format!("#!/bin/sh\n# {note}\nexec /bin/sh \"$@\"\n");
        write_script(&folder.join("fixture-sh"), &text);
    };
    interpreter(&folders[1], "old");
    let search = folders.iter().cloned();
    let search = search.chain(std::env::split_paths(FIXTURE_PATH));
    project.0.search = std::env::join_paths(search).unwrap();
    project.prime();
    interpreter(&folders[0], "new");
    project.run(0);
    assert_eq!(project.ran("t"), 2);
    project.prime();
    interpreter(&folders[0], "newer");
    project.run(0);
    assert_eq!(project.ran("t"), 3);
}

#[test]
fn a_no_cache_comparison_leaves_no_pass_for_the_next_run() {
    let project = Project::new(COMMAND);
    let out = project
        .0
        .invoke(&["run", "--no-cache", "--json", CHECK], "one");
    assert_json_exit(&out, 0);
    project.run(0);
    assert_eq!(project.ran("t"), 2);
    let reused = project.run(0);
    assert_reused(&reused, &[CHECK]);
    assert!(reused["admission"].is_null(), "{reused}");
}
