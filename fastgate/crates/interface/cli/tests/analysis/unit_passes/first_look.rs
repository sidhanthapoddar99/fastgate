//! A check looks at its stored passes before it asks the queue. When they answer every unit it
//! ends there, without a ticket. When one is left it asks as ever, and its worker looks again.

use super::{ALL, Project};
use crate::analysis::gate::worker::{edit_at, git_calls, recording_git};
use crate::common::busy::{Busy, piped, tickets};
use crate::common::{assert_json_exit, conforms, interrupt::output_within};
use std::fs;
use std::time::Duration;

const EVERY: [&str; 2] = ["typecheck", "--json"];

/// Stores the pass of every unit.
fn stored() -> Project {
    let project = Project::new();
    let (doc, exit) = crate::common::document(&project.run(&EVERY));
    assert_eq!(exit, 0, "{doc}");
    for field in ["lease", "threads", "memory_bytes"] {
        assert!(!doc[field].is_null(), "{field}: {doc}");
    }
    project
}

#[test]
fn an_unchanged_check_ends_while_another_run_holds_the_machine() {
    let project = stored();
    let busy = Busy::new(&project.sample);
    let before = tickets(&project.sample);
    let run = piped(project.sample.kept_command().args(EVERY));
    let why = "the check did not end while the machine was held";
    let doc = assert_json_exit(&output_within(run, Duration::from_secs(20), why), 0);
    assert_eq!(tickets(&project.sample), before, "{doc}");
    conforms(&project.sample, &["typecheck"], &doc);
    for row in doc["units"].as_array().unwrap() {
        assert_eq!(row["cache"]["state"], "reused", "{doc}");
    }
    assert_eq!(doc["units"].as_array().unwrap().len(), ALL.len(), "{doc}");
    for field in ["lease", "threads", "memory_bytes"] {
        assert!(doc[field].is_null(), "{field}: {doc}");
    }
    assert_eq!(ALL.map(|unit| project.checks(unit)), [1; 3], "{doc}");

    project.write("web/a.ts", "export const a = 2\n");
    let (run, ticket) = busy.waiting(&EVERY, &[]);
    assert_eq!(ticket["who"]["target"], "typecheck", "{ticket}");
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert!(doc["lease"].is_string(), "{doc}");
    assert_eq!(
        ALL.map(|unit| project.checks(unit)),
        [2, 1, 1],
        "one unit was edited: {doc}"
    );
}

/// No tool under a grant sees these: the start removes them, or sets its own.
#[test]
fn what_the_callers_shell_sets_for_itself_does_not_hide_a_pass() {
    let project = stored();
    let before = tickets(&project.sample);
    let other = tempfile::tempdir().unwrap();
    let mut check = project.sample.kept_command();
    for name in ["PWD", "OLDPWD", "TMPDIR"] {
        check.env(name, other.path());
    }
    check.env("SHLVL", "7").env("INVOCATION_ID", "0".repeat(32));
    let doc = assert_json_exit(&check.args(EVERY).output().unwrap(), 0);
    assert_eq!(tickets(&project.sample), before, "{doc}");

    let mut check = project.sample.kept_command();
    check.env("NODE_OPTIONS", "--no-warnings");
    let doc = assert_json_exit(&check.args(EVERY).output().unwrap(), 0);
    assert!(
        doc["units"][0]["reused"].is_null(),
        "a tool sees this one: {doc}"
    );
}

#[test]
fn a_unit_drawn_for_a_sample_by_the_first_look_runs_fresh_after_the_wait() {
    let project = stored();
    let marks = tempfile::tempdir().unwrap();
    let draw = marks.path().join("draw");
    let env = [("FG_TEST_DRAW_SAMPLES", draw.to_str().unwrap())];
    // The key holds the variable, so its passes are other ones.
    let mut check = project.sample.kept_command();
    assert_json_exit(&check.args(EVERY).envs(env).output().unwrap(), 0);
    fs::write(&draw, "").unwrap();
    let busy = Busy::new(&project.sample);
    let (run, _) = busy.waiting(&EVERY, &env);
    // Only the first look drew them: the worker's own would draw nothing now.
    fs::remove_file(&draw).unwrap();
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    for row in doc["units"].as_array().unwrap() {
        assert_eq!(row["cache"]["state"], "sampled", "{doc}");
    }
    assert_eq!(ALL.map(|unit| project.checks(unit)), [3; 3], "{doc}");
}

/// Every pass still matches the files, but the selection was made before the new one was there.
#[test]
fn a_checkout_edited_while_the_check_looks_is_no_pass() {
    let mut project = Project::new();
    let calls = tempfile::tempdir().unwrap();
    project.env = vec![("PATH", recording_git(calls.path()).into())];
    project.settled("ts", "the passes of this search path");
    fs::remove_file(calls.path().join("git.calls")).unwrap();
    project.reused("ts", "nothing changed");
    // The confirmation opens the checkout again, and only after that lists its files.
    let asked = git_calls(calls.path());
    let opens = |call: &String| call.starts_with("rev-parse --is-inside-work-tree");
    let last = asked.iter().rposition(opens).expect("the check opens Git");
    assert!(asked.iter().position(opens) < Some(last), "{asked:#?}");
    let new = project.root().join("web/new.ts");
    let edit = format!("echo 'export {{}}' > '{}'", new.display());
    edit_at(calls.path(), last + 1, &edit);

    let before = (tickets(&project.sample), project.checks("ts"));
    let (doc, exit) = project.check("ts");
    assert!(new.exists(), "the edit never ran: {doc}");
    assert_eq!(exit, 3, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9013", "{doc}");
    let after = (tickets(&project.sample), project.checks("ts"));
    assert_eq!(
        after, before,
        "nothing ran and nothing was asked for: {doc}"
    );
}
