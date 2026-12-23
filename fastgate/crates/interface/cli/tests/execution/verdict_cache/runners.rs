//! Every runner reuses a pass, with the steps and the wrapper around its target in the key.

use super::*;
use crate::common::{assert_json_exit, target};

/// A project whose commands each add a line to a file of their own name in `.git`, which no
/// snapshot lists.
struct Project(Fixture);

impl Project {
    fn new(config: &str) -> Self {
        let project = Self(Fixture::new());
        project.configure(config);
        project.0.write("note", "echo run >> .git/ran-$1\n");
        for file in ["files/a.txt", "files/b.txt", "made.in"] {
            project.0.write(file, "one");
        }
        project
    }

    fn configure(&self, config: &str) {
        let text = config.replace("DECLARED", "cache-inputs = 'declared'\nreads = ['note']");
        self.0.configure(&text);
    }

    fn run(&self, exit: i32) -> Value {
        let out = self.0.invoke(&["run", "--cache", "--json", "t"], "one");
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
        assert_reused(&report, &["t"]);
    }
}

const COMMAND: &str = "[target.t]\nrunner = 'command'\ncommand = ['sh', 'note', 't']\nDECLARED\n";

const STEP: &str = "needs = ['s']\n[step.s]\ncommand = ['sh', 'note', 's']\ninputs = ['made.in']\n";

const PER_FILE: &str = "[target.t]\nrunner = 'command'\n\
    per-file = { files = ['files/*.txt'], command = ['sh', 'note', 't', '{file}'] }\nDECLARED\n";

const PARTS: &str = "[boundary.scripts]\npaths = ['note', 'made.in']\n[target.t]\nboundary = 'scripts'\nrunner = 'parts'\nparts = ['a', 'b']\nneeds = ['s']\n\
    [step.s]\ncommand = ['sh', 'note', 's']\ninputs = ['made.in']\n\
    [target.a]\nboundary = 'scripts'\nrunner = 'command'\nselection = 'opt-in'\ncommand = ['sh', 'note', 'a', 'files/a.txt']\n\
    cache-inputs = 'declared'\nreads = ['note', 'files/a.txt']\n\
    [target.b]\nboundary = 'scripts'\nrunner = 'command'\nselection = 'opt-in'\ncommand = ['sh', 'note', 'b', 'files/b.txt']\n\
    cache-inputs = 'declared'\nreads = ['note', 'files/b.txt']\n";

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
fn every_runner_reuses_unless_the_project_says_no() {
    for (written, runs) in [
        ("", 1),
        ("[cache]\nreuse = true\n", 1),
        ("[cache]\nreuse = false\n", 2),
    ] {
        let project = Project::new(&format!("{COMMAND}{written}"));
        for _ in 0..2 {
            let out = project.0.invoke(&["run", "--json", "t"], "one");
            assert_json_exit(&out, 0);
        }
        assert_eq!(project.ran("t"), runs, "{written:?}");
    }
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
fn a_hit_does_not_start_the_step_and_a_changed_step_misses() {
    let config = format!("{COMMAND}{STEP}");
    let project = Project::new(&config);
    project.prime();
    assert_eq!((project.ran("s"), project.ran("t")), (1, 1));
    project.0.write("made.in", "two");
    project.run(0);
    assert_eq!((project.ran("s"), project.ran("t")), (2, 2));
    project.configure(&config.replace("'note', 's'", "'note', 's', 'again'"));
    assert_moved(&project.run(0), "t", "action");
    assert_eq!((project.ran("s"), project.ran("t")), (3, 3));
    project.prime();
}

#[test]
fn a_step_that_does_not_say_what_it_reads_runs_every_time_with_its_reason() {
    let config = format!("{COMMAND}{STEP}").replace("inputs = ['made.in']\n", "");
    let project = Project::new(&config);
    project.run(0);
    let report = project.run(0);
    assert_eq!(project.ran("t"), 2);
    let why = report["targets"][0]["cache"]["why"].as_str().unwrap();
    assert!(why.contains("the step `s` names no `inputs`"), "{report}");
}

#[test]
fn a_changed_wrapper_misses() {
    let project = Project::new(&format!("{COMMAND}wrap = ['env']\n"));
    project.prime();
    project.configure(&format!("{COMMAND}wrap = ['env', 'WRAPPED=1']\n"));
    assert_moved(&project.run(0), "t", "action");
    assert_eq!(project.ran("t"), 2);
}

#[test]
fn each_part_keeps_its_own_pass_and_the_shared_step_waits_for_a_miss() {
    let project = Project::new(PARTS);
    project.run(0);
    assert_eq!(project.ran("s"), 1);
    let report = project.run(0);
    let counts = |project: &Project| ["s", "a", "b"].map(|name| project.ran(name));
    assert_eq!(counts(&project), [1, 1, 1], "{report}");
    let all = target(&report, "t");
    assert_eq!(all["reused"]["passed"], 2, "{report}");
    for part in all["parts"].as_array().unwrap() {
        assert_eq!(part["reused"]["passed"], 1, "{report}");
        assert_eq!(part["cases"]["passed"], 1, "{report}");
    }

    project.0.write("files/b.txt", "two");
    let report = project.run(0);
    assert_eq!(counts(&project), [2, 1, 2], "{report}");
    let mixed = target(&report, "t");
    assert!(mixed["reused"].is_null(), "{report}");
    assert_eq!(mixed["cases"]["passed"], 2, "{report}");
    assert_eq!(mixed["parts"][0]["reused"]["passed"], 1, "{report}");
    assert!(mixed["parts"][1]["reused"].is_null(), "{report}");
    assert_eq!(mixed["parts"][1]["cache"]["state"], "fresh", "{report}");

    // What the shared step reads decides every part.
    project.0.write("made.in", "two");
    project.run(0);
    assert_eq!(counts(&project), [3, 2, 3]);
}

#[test]
fn parts_that_run_side_by_side_reuse_their_passes_too() {
    let config = PARTS.replace("needs = ['s']\n", "");
    let project = Project::new(&config);
    let first = project.run(0);
    let report = project.run(0);
    assert_eq!(target(&report, "t")["reused"]["passed"], 2, "{report}");
    project.0.write("files/b.txt", "two");
    let report = project.run(0);
    assert_eq!([project.ran("a"), project.ran("b")], [1, 2], "{report}");
    let mixed = target(&report, "t");
    assert!(mixed["reused"].is_null(), "{report}");
    assert_eq!(mixed["cases"]["passed"], 2, "{report}");
    assert_eq!(mixed["parts"][0]["reused"]["passed"], 1, "{report}");
    if target(&first, "t")["cpu_ms"].is_number() {
        assert!(mixed["cpu_ms"].is_number(), "{report}");
        assert!(mixed["effective_width"].is_number(), "{report}");
        assert!(report["effective_width"].is_number(), "{report}");
    }
    let cache = &mixed["parts"][1]["cache"];
    assert_eq!(cache["changed"], serde_json::json!(["files"]), "{report}");
}

#[test]
fn a_target_that_one_run_starts_in_two_targets_stores_no_pass() {
    let both = "[target.u]\nboundary = 'scripts'\nrunner = 'parts'\nparts = ['a']\n";
    let project = Project::new(&format!("{PARTS}{both}"));
    let invoke = |names: &[&str]| {
        let args = [&["run", "--cache", "--json"][..], names].concat();
        assert_json_exit(&project.0.invoke(&args, "one"), 0)
    };
    let report = invoke(&["t", "u"]);
    assert_eq!(project.ran("a"), 2);
    assert_eq!(report["cases"]["overlap"], 1, "{report}");
    let report = invoke(&["a"]);
    assert_eq!(project.ran("a"), 3, "{report}");
    let report = invoke(&["a"]);
    assert_eq!(project.ran("a"), 3, "{report}");
}

#[test]
fn a_target_named_beside_the_one_it_is_a_part_of_runs_once_and_keeps_its_pass() {
    let project = Project::new(PARTS);
    for _ in 0..2 {
        let args = ["run", "--cache", "--json", "t", "a"];
        let report = assert_json_exit(&project.0.invoke(&args, "one"), 0);
        assert_eq!(project.ran("a"), 1, "{report}");
    }
}

#[test]
fn a_target_bound_to_its_checkout_reuses_its_pass_there_and_nowhere_else() {
    let project = Project::new(&format!("{COMMAND}path-independent = false\n"));
    project.0.commit_inputs();
    project.prime();
    let sibling = tempfile::tempdir().unwrap();
    let tree = sibling.path().join("linked");
    (project.0).git(&[
        "worktree",
        "add",
        "--detach",
        tree.to_str().unwrap(),
        "HEAD",
    ]);
    // A worktree's `.git` is a file, so a command that does start fails there.
    let mut command = project.0.command("one");
    command
        .current_dir(&tree)
        .args(["run", "--cache", "--json", "t"]);
    let out = command.output().unwrap();
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(report["targets"][0]["reused"].is_null(), "{report}");
    assert_moved(&report, "t", "action");
}

#[test]
fn another_interpreter_first_on_the_search_path_misses() {
    let mut project = Project::new(&COMMAND.replace("'sh', 'note'", "'./tool'"));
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
        .invoke(&["run", "--no-cache", "--json", "t"], "one");
    assert_json_exit(&out, 0);
    project.run(0);
    assert_eq!(project.ran("t"), 2);
    let reused = project.run(0);
    assert_reused(&reused, &["t"]);
    assert!(reused["admission"].is_null(), "{reused}");
}
