//! What stored passes answer before a run asks the queue. One that ends while the run waits there
//! answers nothing.

use super::whole::Project;
use crate::common::busy::{Busy, asking, piped, until_beside};
use crate::common::kinds::kind;
use crate::common::tools::Tools;
use crate::common::{commit, document, git, target};
use serde_json::Value;
use std::fs;
use std::process::Command;

const CONFIG: &str = "\
paths: ['**']
custom:
  t: { type: test, run: [sh, note, t], reads: [] }
  style: { type: lint, run: ['true'], reads: [] }
  types: { type: typecheck, run: ['true'], reads: [] }
  last: { type: check, run: [sh, note, last], reads: [] }
  beside: { type: test, when: asked, run: ['true'], reads: [] }
";
/// The checks that have a pass at the start.
const PASSED: [&str; 4] = ["run", "app.t", "app.style", "app.types"];

/// The test `t` is red while `GIT/red` is there, and then ends only once `GIT/go` is too.
const NOTE: &str = "echo $1 >> 'GIT/ran'\ncd 'GIT'\n[ $1 = t ] && [ -e red ] || exit 0\n\
    : > met\nuntil [ -e go ]; do sleep 0.02; done\nexit 1\n";

fn fastgate(project: &Project, words: &[&str]) -> Command {
    let mut command = project.sample.kept_command();
    command.envs(project.capacity).args(words).arg("--json");
    command
}

/// A project with a pass of `t` and none of `last`. It has one thread, so each run waits for the
/// one before.
fn project() -> Project {
    let mut project = Project::custom(CONFIG);
    project.sample.machine("cpu=1 memory=2GiB");
    project.capacity = Some(crate::common::FIXED_QUEUE);
    project.write("note", NOTE);
    project.write(".gitignore", "/target\n/made/\n");
    commit(project.root(), "a test that can turn red");
    project.write("made/here.txt", "one\n");
    let mut before = fastgate(&project, &PASSED);
    let (doc, exit) = document(&before.output().unwrap());
    assert_eq!(exit, 0, "{doc:#}");
    project
}

/// `t` turns red in another worktree over the same files, while the runs of `waiting` wait for
/// their turn one after another. The report of the last.
fn red_beside(project: &Project, waiting: &[&[&str]]) -> (Value, i32) {
    let slots = tempfile::tempdir().unwrap();
    let slot = slots.path().join("slot");
    let add = ["worktree", "add", "-q", "--detach", slot.to_str().unwrap()];
    git(project.root(), &add);
    fs::create_dir(slot.join("made")).unwrap();
    fs::write(slot.join("made/here.txt"), "one\n").unwrap();
    project.write(".git/red", "");
    let mut red = fastgate(project, &["run", "--no-cache", "app.t"]);
    let mut red = piped(red.current_dir(&slot));
    until_beside(&mut red, "the test is red", || {
        project.git.join("met").exists()
    });
    let ask = |words: &&[&str]| asking(&project.sample, &mut fastgate(project, words)).0;
    let waiting: Vec<_> = waiting.iter().map(ask).collect();
    project.write(".git/go", "");
    let (doc, exit) = document(&red.wait_with_output().unwrap());
    assert_eq!(exit, 1, "{doc:#}");
    let mut last = None;
    for run in waiting {
        last = Some(document(&run.wait_with_output().unwrap()));
    }
    last.expect("a run that waited")
}

/// Which of the project's own targets started, in their order.
fn ran(project: &Project) -> String {
    fs::read_to_string(project.git.join("ran")).unwrap()
}

/// Nothing starts in this gate before its tests are judged, and only the command after them has no
/// pass.
#[test]
fn a_gate_starts_a_test_that_turned_red_while_it_waited() {
    let project = project();
    let (doc, exit) = red_beside(&project, &[&["run", "--only", "tests"]]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(kind(&doc, "tests")["status"], "failed", "{doc:#}");
    assert_eq!(ran(&project), "t\nt\nt\n", "{doc:#}");
}

/// Git lists no file here that moved, but the test's pass counts the one that did.
#[test]
fn a_gate_starts_a_test_whose_ignored_file_changed_while_it_waited() {
    let project = project();
    let busy = Busy::holding(&project.sample, "1", &[crate::common::FIXED_QUEUE]);
    let mut gate = fastgate(&project, &["run", "--only", "tests"]);
    let (gate, _) = busy.waiting_for(&mut gate);
    project.write("made/here.txt", "two\n");
    busy.free();
    let (doc, exit) = document(&gate.wait_with_output().unwrap());
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(ran(&project), "t\nt\nlast\n", "{doc:#}");
}

/// Nothing that the gate looks at again tells of the change, only mise does.
#[test]
fn a_gate_starts_a_test_whose_variables_of_mise_changed_while_it_waited() {
    let (project, tools) = (project(), Tools::new());
    tools.configures("[env]\nFLAVOUR = 'one'\n", &[]);
    tools.sets("{\"FLAVOUR\": \"one\"}");
    let asks = |words: &[&str]| {
        let mut command = fastgate(&project, words);
        command.env("PATH", &tools.path);
        command
    };
    let (doc, exit) = document(&asks(&PASSED).output().unwrap());
    assert_eq!(exit, 0, "{doc:#}");
    let busy = Busy::holding(&project.sample, "1", &[crate::common::FIXED_QUEUE]);
    let (gate, _) = busy.waiting_for(&mut asks(&["run", "--only", "tests"]));
    tools.sets("{\"FLAVOUR\": \"two\"}");
    busy.free();
    let (doc, exit) = document(&gate.wait_with_output().unwrap());
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(ran(&project), "t\nt\nt\nlast\n", "{doc:#}");
}

/// The runs before it store the passes that this one waits for, so this one starts nothing. With
/// one target left its worker runs it itself, and with two it has workers for them.
#[test]
fn a_run_reuses_no_pass_that_ended_while_it_waited() {
    for left in [&["app.last"][..], &["app.last", "app.beside"]] {
        let project = project();
        let words = [&["run", "--only", "tests"], left].concat();
        let all = [&["run", "app.t"], left].concat();
        let (doc, exit) = red_beside(&project, &[&words, &all]);
        for name in left {
            assert!(!target(&doc, name)["reused"].is_null(), "{doc:#}");
        }
        assert_ne!(exit, 0, "{left:?}: {doc:#}");
        assert!(target(&doc, "app.t")["reused"].is_null(), "{doc:#}");
    }
}
