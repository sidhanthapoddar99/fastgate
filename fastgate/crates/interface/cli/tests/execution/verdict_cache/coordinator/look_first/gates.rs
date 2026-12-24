//! A gate looks at the stored passes of its tests while it holds the checkout, before it asks the
//! queue. When a file changed while it waited there, it chooses its work again.

use super::super::refusals::{beta_edits, editing_cargo};
use super::super::{NAMES, executions, run_all, workspace, workspace_with};
use super::{at_once, edit};
use crate::common::busy::{Busy, piped, tickets};
use crate::common::{assert_json_exit, assert_reused, commit, conforms, stdout, target};
use std::fs;

#[test]
fn a_gate_looks_first_too() {
    let project = workspace();
    let gate = ["gate", "--test-all", "--json"];
    // The temp folder of the caller is in no key, before the wait and after it.
    let temp = tempfile::tempdir().unwrap();
    let temp = temp.path().to_str().unwrap();
    // A gate's one grant must fund a Rust case.
    let env = [("FG_TEST_COLD_MEMORY_MIB", "2048"), ("TMPDIR", temp)];
    run_all(&project, &env);
    let busy = Busy::new(&project);
    let before = tickets(&project);
    let report = at_once(piped(project.kept_command().args(gate).envs(env)));
    assert_eq!(tickets(&project), before, "{report}");
    conforms(&project, &["gate"], &report);
    assert!(report["lease"].is_null(), "{report}");
    let tests = &report["rungs"][2];
    assert_eq!(tests["status"], "passed", "{report}");
    assert_reused(&tests["details"], &NAMES);

    edit(&project, "alpha", "edited");
    let (run, ticket) = busy.waiting(&gate, &env);
    assert_eq!(ticket["who"]["target"], "gate", "{ticket}");
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    let details = &report["rungs"][2]["details"];
    assert_reused(details, &["beta", "gamma"]);
    assert!(target(details, "alpha")["reused"].is_null(), "{report}");
    assert!(report["lease"].is_string(), "{report}");
}

/// A share above the machine's budget is clamped when a request is sized, with a warning. A gate
/// whose stored passes answer every test asks the queue for nothing, so it sizes nothing either.
#[test]
fn a_gate_its_passes_answer_whole_sizes_no_request() {
    let project = workspace();
    let config = project.dir.path().join("fastgate.toml");
    let text = crate::common::project_text(&config).unwrap();
    crate::common::write_test_project(&config, text + "[share]\ncpu = '99999'\n").unwrap();
    commit(project.dir.path(), "a share above the machine");
    let env = [("FG_TEST_COLD_MEMORY_MIB", "2048")];
    run_all(&project, &env);
    let mut gate = project.kept_command();
    gate.args(["gate", "--test-all", "--json"]).envs(env);
    let report = assert_json_exit(&gate.output().unwrap(), 0);
    assert!(report["lease"].is_null(), "{report}");
    assert_reused(&report["rungs"][2]["details"], &NAMES);
    let said = report["diagnostics"].as_array().expect("diagnostics");
    assert!(said.iter().all(|d| d["code"] != "FG8026"), "{report}");
}

/// Nothing of the gate has started while it waits, so it chooses again from the files as they are
/// then, and keeps the grant that it waited for.
#[test]
fn a_gate_that_waited_chooses_again_from_the_files_as_they_are() {
    let project = workspace();
    let env = [("FG_TEST_COLD_MEMORY_MIB", "2048")];
    run_all(&project, &env);
    edit(&project, "alpha", "edited");
    let busy = Busy::new(&project);
    let (run, ticket) = busy.waiting(&["gate", "--test-all", "--json"], &env);
    edit(&project, "beta", "edited while the gate waits");
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    let details = &report["rungs"][2]["details"];
    assert_reused(details, &["gamma"]);
    for edited in ["alpha", "beta"] {
        assert!(target(details, edited)["reused"].is_null(), "{report}");
    }
    assert_eq!(report["lease"], ticket["run"], "{report}");
    assert_eq!(executions(&project).len(), 5);
}

/// It begins again without a word in its report, so its progress says why, once.
#[test]
fn a_gate_that_chooses_again_says_why_to_the_one_who_watches() {
    let project = workspace();
    let env = [("FG_TEST_COLD_MEMORY_MIB", "2048")];
    run_all(&project, &env);
    edit(&project, "alpha", "edited");
    let busy = Busy::new(&project);
    let (run, _) = busy.waiting(&["gate", "--test-all"], &env);
    edit(&project, "beta", "edited while the gate waits");
    busy.free();
    let out = run.wait_with_output().unwrap();
    let text = stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let said: Vec<_> = (text.lines())
        .filter_map(|line| line.strip_prefix("fastgate gate: "))
        .collect();
    let again = "a file changed while the gate waited, so it chose its work again";
    assert_eq!(said.len(), 2, "{text}");
    assert!(said[0].starts_with("3 targets · "), "{text}");
    assert_eq!(said[1], again, "{text}");
}

/// The config that the gate waited with is no more, and the new one leaves a target out.
#[test]
fn a_gate_that_waited_goes_by_the_config_as_it_is() {
    let project = workspace();
    let env = [("FG_TEST_COLD_MEMORY_MIB", "2048")];
    run_all(&project, &env);
    edit(&project, "alpha", "edited");
    edit(&project, "beta", "edited");
    let busy = Busy::new(&project);
    let (run, _) = busy.waiting(&["gate", "--test-all", "--json"], &env);
    let config = project.dir.path().join("fastgate.toml");
    let text = crate::common::project_text(&config).unwrap();
    assert!(text.contains("[target.beta]\n"), "{text}");
    let text = text.replace("[target.beta]\n", "[target.beta]\nselection = \"opt-in\"\n");
    crate::common::write_test_project(&config, text).unwrap();
    busy.free();
    let report = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    let ran = |name: &str| {
        executions(&project)
            .iter()
            .filter(|ran| *ran == name)
            .count()
    };
    assert_eq!((ran("alpha"), ran("beta")), (2, 1), "{report}");
}

/// The new file is no input of any target, so every stored pass still stands on the files as they
/// are, and the gate that the passes answered stays green.
#[test]
fn a_file_that_no_target_reads_may_come_while_the_gate_looks() {
    let project = workspace_with(beta_edits);
    let tools = tempfile::tempdir().unwrap();
    let new = project.dir.path().join("notes.txt");
    let path = editing_cargo(tools.path(), &format!("echo new > '{}'", new.display()));
    let env = [("PATH", path.as_str()), ("FG_TEST_COLD_MEMORY_MIB", "2048")];
    run_all(&project, &env);
    let gate = ["gate", "--test-all", "--json"];
    let run = || {
        project
            .kept_command()
            .args(gate)
            .envs(env)
            .output()
            .unwrap()
    };
    let before = tickets(&project);
    let whole = assert_json_exit(&run(), 0);
    assert_reused(&whole["rungs"][2]["details"], &NAMES);
    fs::write(tools.path().join("arm"), "").unwrap();
    let report = assert_json_exit(&run(), 0);
    assert!(new.exists(), "the edit never ran: {report}");
    assert_reused(&report["rungs"][2]["details"], &NAMES);
    assert_eq!(tickets(&project), before, "{report}");
}
