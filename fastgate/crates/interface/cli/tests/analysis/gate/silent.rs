//! A `wrap` that never answers costs a gate its time once, until a command of the project ran.

use super::command_units::unit_at;
use super::{gate_with_env, guard_off, statuses};
use crate::common::busy::Busy;
use crate::common::manager::Manager;
use crate::common::{Sample, assert_json_exit, code, commit, stdout, write};
use std::fs;

/// The most that one question may take.
const LIMIT: (&str, &str) = ("FG_TEST_ASK_LIMIT_MS", "2000");
const UNITS: [(&str, &str); 3] = [("style", "lint"), ("cases", "test"), ("rules", "check")];

/// A gate with a command on three rungs, each under the `wrap` of `manager`. All have passed. From
/// then on the `wrap` answers no question, and still starts the commands.
fn silent(manager: &Manager) -> Sample {
    let main = format!(
        "gate: {{ without: [typecheck] }}\nchecks:\n  {}\n",
        manager.wrap()
    );
    let sample = Sample::with_config(&[("fastgate.yaml", &main)]);
    let root = sample.dir.path();
    for (name, rung) in UNITS {
        let path = format!("read/{name}.txt");
        write(root, &path, "ok\n");
        unit_at(&sample, name, rung, &path);
    }
    commit(root, "a command on three rungs");
    gate_with_env(&sample, &["--all"], 0, &[]);
    manager.sets("case $1 in */sh) ;; *) sleep 300 ;; esac");
    manager.starts();
    sample
}

/// The gate's supervisor looks at the tests before it asks the queue, and its worker at the commands
/// of each rung. The three rungs know of two waits, and the text names the `wrap` once.
#[test]
fn a_gate_waits_for_a_silent_wrap_once_until_a_command_ran() {
    if guard_off() {
        return;
    }
    let manager = Manager::new("");
    let sample = silent(&manager);
    let doc = gate_with_env(&sample, &["--all"], 0, &[LIMIT]);
    assert_eq!(statuses(&doc)[2], "passed", "{doc:#}");
    let questions = "before the first command, and before the check rung";
    assert_eq!(manager.starts(), UNITS.len() + 2, "{questions}: {doc:#}");

    let out = sample.run_env(&["gate", "--all"], &[LIMIT]);
    let text = stdout(&out);
    assert_eq!(code(&out), 0, "{text}");
    for part in ["warning[FG4026]: ", "= note: this run waited "] {
        assert_eq!(text.matches(part).count(), 1, "{part}: {text}");
    }
}

/// Nothing of the gate ran while it waited in the queue, so it goes on from what it knows.
#[test]
fn a_gate_that_chooses_again_does_not_wait_again() {
    if guard_off() {
        return;
    }
    let manager = Manager::new("");
    let sample = silent(&manager);
    let busy = Busy::new(&sample);
    let (run, _) = busy.waiting(&["gate", "--test-all", "--json"], &[LIMIT]);
    assert_eq!(manager.starts(), 1, "one question");
    fs::write(sample.dir.path().join("read/cases.txt"), "ok").unwrap();
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert_eq!(manager.starts(), 1, "the command alone: {doc:#}");
}
