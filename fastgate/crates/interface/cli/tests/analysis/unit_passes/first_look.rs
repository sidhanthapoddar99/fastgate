//! A check looks at its stored passes before it asks the queue. When they answer every unit it
//! ends there, without a ticket. When one is left it asks as ever, and its worker looks again.

use super::{ALL, Project};
use crate::analysis::gate::worker::{edit_at, git_calls, recording_git};
use crate::common::busy::{Busy, piped, tickets};
use crate::common::{assert_json_exit, conforms, interrupt::output_within, kinds::error};
use fastgate_base::test_wait::HUNG;
use std::fs;

const EVERY: [&str; 6] = ["run", "--only", "types", "--delta", "HEAD", "--json"];

/// Stores the pass of every unit.
fn stored() -> Project {
    let project = Project::new();
    let (doc, exit) = crate::common::document(&project.run(&EVERY));
    assert_eq!(exit, 0, "{doc}");
    for field in ["lease", "admission"] {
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
    let doc = assert_json_exit(&output_within(run, HUNG, why), 0);
    assert_eq!(tickets(&project.sample), before, "{doc}");
    conforms(&project.sample, &["run"], &doc);
    for row in doc["targets"].as_array().unwrap() {
        assert_eq!(row["cache"]["state"], "reused", "{doc}");
    }
    assert_eq!(doc["targets"].as_array().unwrap().len(), ALL.len(), "{doc}");
    for field in ["lease", "admission"] {
        assert!(doc[field].is_null(), "{field}: {doc}");
    }
    assert_eq!(ALL.map(|unit| project.checks(unit)), [1; 2], "{doc}");

    project.write("web/a.ts", "export const a = 2\n");
    let (run, ticket) = busy.waiting(&EVERY, &[]);
    assert_eq!(ticket["who"]["target"], "run:kinds", "{ticket}");
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert!(doc["lease"].is_string(), "{doc}");
    assert_eq!(
        ALL.map(|unit| project.checks(unit)),
        [2, 1],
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
        doc["targets"][0]["reused"].is_null(),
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
    for row in doc["targets"].as_array().unwrap() {
        assert_eq!(row["cache"]["state"], "sampled", "{doc}");
    }
    assert_eq!(ALL.map(|unit| project.checks(unit)), [3; 2], "{doc}");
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
    assert_eq!(error(&doc)["code"], "FG9013", "{doc}");
    let after = (tickets(&project.sample), project.checks("ts"));
    assert_eq!(
        after, before,
        "nothing ran and nothing was asked for: {doc}"
    );
}

#[test]
fn an_ignored_json_file_while_typecheck_waits_does_not_stop_it() {
    let project = Project::new();
    project.write(".gitignore", "log/\n");
    crate::common::commit(project.root(), "ignore log/");
    let args = ["run", "ts.typecheck", "--json"];
    let log = project.root().join("log/run.json");
    fs::create_dir_all(log.parent().unwrap()).unwrap();

    // New, changed, then removed while waiting for the machine.
    for (step, edit) in [
        ("new", Some("{\"step\":1}\n")),
        ("changed", Some("{\"step\":2}\n")),
        ("removed", None),
    ] {
        project.write("web/a.ts", &format!("export const a = '{step}';\n"));
        let busy = Busy::new(&project.sample);
        let (run, _) = busy.waiting(&args, &[]);
        match edit {
            Some(text) => fs::write(&log, text).unwrap(),
            None => fs::remove_file(&log).unwrap(),
        }
        busy.free();
        let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
        assert_eq!(doc["targets"][0]["status"], "passed", "{step}: {doc}");
    }
}

#[test]
fn a_waiting_typecheck_uses_updated_ignored_source_and_never_reuses_it_for_old_content() {
    let project = Project::new();
    let root = project.root().canonicalize().unwrap();
    project.write(".gitignore", "gen/\n");
    let custom_tsc = super::TSC.replace(
        "if [ -e ../.git/fail ];",
        "if grep -qs broken ../gen/types.ts || [ -e ../.git/fail ];",
    );
    project.write("web/tsc", &custom_tsc);
    crate::common::commit(project.root(), "tsc reads ignored gen/types.ts");
    let gen_file = root.join("gen/types.ts");
    fs::create_dir_all(gen_file.parent().unwrap()).unwrap();
    fs::write(&gen_file, "export const v = 1;\n").unwrap();
    fs::write(root.join(".git/read"), format!("{}\n", gen_file.display())).unwrap();

    let args = ["run", "ts.typecheck", "--json"];
    project.write("web/a.ts", "export const a = 10;\n");
    let busy = Busy::new(&project.sample);
    let (run, _) = busy.waiting(&args, &[]);
    // Change ignored file while waiting: worker must judge the new content (v = 2).
    fs::write(&gen_file, "export const v = 2;\n").unwrap();
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
    let after_first = project.checks("ts");

    // Changing back to v = 1 must NOT reuse the pass stored for v = 2.
    fs::write(&gen_file, "export const v = 1;\n").unwrap();
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(
        project.checks("ts"),
        after_first + 1,
        "must not reuse v = 2 pass for v = 1: {doc}"
    );

    // Changing to broken while waiting must fail (judges the new content).
    project.write("web/a.ts", "export const a = 11;\n");
    let busy = Busy::new(&project.sample);
    let (run, _) = busy.waiting(&args, &[]);
    fs::write(&gen_file, "export const broken = 1;\n").unwrap();
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 1);
    assert_eq!(doc["targets"][0]["status"], "failed", "{doc}");
}

/// The worker selects from the files as it finds them, so its verdict and its pass are those of the
/// tree with the new file.
#[test]
fn an_untracked_source_or_tsconfig_that_comes_while_a_typecheck_waits_is_checked() {
    let args = ["run", "ts.typecheck", "--json"];
    for (file, text, later) in [
        ("web/untracked.ts", "export const u = 1;\n", "export {};\n"),
        ("web/tsconfig.json", "{\"strict\": true}\n", "{}\n"),
    ] {
        let project = Project::new();
        project.write("web/a.ts", "export const a = 2;\n");
        let busy = Busy::new(&project.sample);
        let (run, _) = busy.waiting(&args, &[]);
        project.write(file, text);
        busy.free();
        let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
        let checked = project.checks("ts");
        let (again, _) = project.check("ts");
        assert_eq!(project.checks("ts"), checked, "{file}: {doc}\n{again}");
        project.write(file, later);
        project.check("ts");
        assert_eq!(project.checks("ts"), checked + 1, "{file} is an input");
    }
}
