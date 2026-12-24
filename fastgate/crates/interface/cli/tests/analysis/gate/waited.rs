//! What the gate's starter found out speaks for the files that it looked at first. The worker, which
//! judges the rungs, takes it over only when it finds the same ones.

use super::command_units::unit_at;
use super::worker::{edit_at, git_calls, recording_git};
use super::{fixture, gate_with_env, guard_off, statuses};
use crate::common::commit;
use std::fs;

/// The test fails on the files that are there when the gate begins, and when its worker does. For a
/// moment between them another text is there, which has a pass, and the starter looks for passes
/// just then. Passes answer the rungs before the tests, so no program starts there, and only the
/// last command needs a worker.
#[test]
fn a_pass_for_files_that_were_undone_answers_no_test() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let units = [
        ("style", "lint"),
        ("types", "typecheck"),
        ("cases", "test"),
        ("rules", "check"),
    ];
    let at = |name: &str| format!("read/{name}.txt");
    let config = units.map(|(name, rung)| unit_at(name, rung, &at(name)));
    fs::create_dir(root.join("read")).unwrap();
    for (name, _) in units {
        fs::write(root.join(at(name)), "ok\n").unwrap();
    }
    let cases = root.join(at("cases"));
    fs::write(&cases, "bad\n").unwrap();
    crate::common::write(root, "fastgate.toml", &config.concat());
    commit(root, "a command on each rung, and a test that fails");

    let calls = tempfile::tempdir().unwrap();
    let path = recording_git(calls.path());
    let mut rules = String::from("ok");
    let mut gate = |exit: i32| {
        // Another text of the same rules, so the last command has no stored pass.
        rules.push('\n');
        fs::write(root.join(at("rules")), &rules).unwrap();
        gate_with_env(&sample, &["--all"], exit, &[("PATH", path.as_str())])
    };
    fs::write(&cases, "ok\n").unwrap();
    gate(0);
    edit_at(calls.path(), usize::MAX, "");
    let doc = gate(0);
    let tests = &doc["rungs"][2]["details"]["targets"][0];
    assert!(tests["reused"].is_object(), "{tests:#}");
    // The gate chooses its work by this diff, and looks for passes after the call that follows.
    let asked = git_calls(calls.path());
    let chooses = |call: &String| call.contains(" diff --raw ") && !call.contains(" --cached ");
    let passes = asked.iter().position(chooses).expect("a diff") + 2;

    let (shown, folder) = (cases.display(), calls.path().display());
    // `ok` is there from the look for passes until Git call `back`.
    let mut switched = |back: usize, exit: i32| {
        fs::write(&cases, "bad\n").unwrap();
        fs::write(calls.path().join("back"), format!("echo bad > '{shown}'")).unwrap();
        let there = format!(
            "echo ok > '{shown}'; mv '{folder}/back' '{folder}/edit'; echo {back} > '{folder}/at'"
        );
        edit_at(calls.path(), passes, &there);
        gate(exit)
    };
    // The worker ends this gate after its first look at the files, because the text is another.
    switched(usize::MAX, 3);
    let lists = |call: &String| call.contains(" --stage --cached --others ");
    let asked = git_calls(calls.path());
    let listed: Vec<_> = (1..).zip(&asked).filter(|(_, call)| lists(call)).collect();
    // The starter lists the files when it begins, and once more to confirm a pass that it found.
    assert!(listed.len() > 2, "{asked:#?}");
    let worker = listed.last().unwrap().0;
    let doc = switched(worker, 1);
    assert!(!calls.path().join("at").exists(), "the text was put back");
    assert_eq!(statuses(&doc)[2], "failed", "{doc:#}");
}
