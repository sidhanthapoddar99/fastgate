//! How often one gate asks Git and mise when nothing changed, and that it asks again once
//! something did.

use super::command_units::{command_at, unit};
use super::{
    APP, PASSES, Sample, app_with, commit, fixture, gate_with_env, guard_off, statuses, word,
};
use crate::common::tools::{TOOL, Tools};
use serde_json::Value;
use std::fs;

/// Adds and commits a command on the check rung that runs mise's tool, in a boundary of its own, so
/// an edit of the test's files leaves its pass alone.
fn with_contract(sample: Sample) -> Sample {
    sample.write("app/contract", "ok\n");
    let text = format!(
        "paths: [app/contract]\ncustom:\n  \
         tool: {{ type: check, run: [{TOOL}, app/contract], reads: [] }}\n"
    );
    sample.write(".fastgate/boundaries/contract.yaml", &text);
    commit(sample.dir.path(), "a command on the check rung");
    sample
}

fn gate(tools: &Tools, sample: &Sample, expected: i32) -> Value {
    gate_with_env(sample, &["--all"], expected, &[("PATH", &tools.path)])
}

/// The gate's sample with the check command and the test command `test`.
fn sample(test: &str) -> Sample {
    let sample = fixture();
    sample.write(APP, &app_with(test));
    with_contract(sample)
}

/// The gate's sample with the check command and a command on each native rung. The fixture's native
/// tools are scripts, which run every time, and here every rung answers from its pass, so no
/// boundary has a language.
fn quiet_sample() -> Sample {
    quiet_with(r#"test "$(cat app/s)" = ok"#)
}

/// The same with `lint` as the command on the lint rung, which reads `app/s`.
fn quiet_with(lint: &str) -> Sample {
    let sample = fixture();
    let tests = format!(
        "paths: [verdict.txt, app/**]\ncustom:\n  \
         tests: {{ type: test, run: [/bin/sh, -c, {}], reads: [] }}\n",
        word(PASSES)
    );
    sample.config(&[("boundaries/app.yaml", &tests)]);
    for file in ["app/s", "app/t"] {
        sample.write(file, "ok\n");
    }
    command_at(&sample, ("s", "lint", "app/s"), lint);
    unit(&sample, "t", "typecheck", "t");
    with_contract(sample)
}

#[test]
fn an_unchanged_gate_asks_git_and_mise_once_for_each_answer() {
    if guard_off() {
        return;
    }
    check_calls(&quiet_sample());
}

fn check_calls(sample: &Sample) {
    let tools = Tools::new();
    gate(&tools, sample, 0);
    tools.start_count();
    let doc = gate(&tools, sample, 0);
    assert_eq!(statuses(&doc), ["passed"; 4]);
    let (git, mise) = (tools.read("git"), tools.read("mise"));
    assert_eq!(tools.count("mise", "which"), 0, "{mise}");
    // The gate looks at the tests, then all command rungs together. A second look
    // confirms each of them, and asks no version manager again.
    let looks = 2;
    assert!(tools.count("mise", "bin-paths") <= looks, "{mise}");
    for (words, most) in [
        // The gate selects once and confirms the tree at the end. Each look starts from a list
        // made before it.
        ("--stage --cached --others", 2 + looks),
        // A look that starts from the look before it takes what that one read as well.
        ("--directory --ignored", 2 * looks),
        ("--verify --quiet HEAD", 2),
        ("diff --raw", 4),
        // Each process opens the checkout once, and each look checks twice that it did not move.
        ("rev-parse --is-inside-work-tree", 2 + 2 * looks),
        // The listing holds the names and the entries.
        ("ls-files -z --cached --others", 0),
        ("ls-files --stage", 0),
    ] {
        let calls = tools.count("git", words);
        assert!(calls <= most, "{words}: {calls} calls, over {most}:\n{git}");
    }
    assert!(!git.lines().any(|call| call.ends_with("ls-files -z")));
}

/// The gate looks at its tests and then at all its commands. Each look asks mise which
/// tools there are. What it sets for them is asked once, while each file that decides it stays.
#[test]
fn an_unchanged_gate_asks_mise_once_what_it_sets() {
    if guard_off() {
        return;
    }
    let (sample, tools) = (quiet_sample(), Tools::new());
    let variables = "variables.toml";
    tools.write(variables, "FLAVOUR = 'one'\n");
    tools.configures("[env]\n_.file = 'variables.toml'\n", &[variables]);
    tools.sets("{\"FLAVOUR\": \"one\"}");
    gate(&tools, &sample, 0);
    let asks = || {
        tools.start_count();
        let doc = gate(&tools, &sample, 0);
        assert_eq!(statuses(&doc), ["passed"; 4]);
        ["config ls", "env --json"].map(|words| tools.count("mise", words))
    };
    assert_eq!(asks(), [2, 1], "{}", tools.read("mise"));
    tools.grows(variables);
    assert_eq!(asks(), [2, 2], "{}", tools.read("mise"));
}

/// Runs the gate until every pass is stored, then once more with a test that runs `act`, and wants
/// the check rung's command to run the program that mise starts by then, which fails.
fn switched_by_a_test(folders: &str, act: impl Fn(&str) -> String) {
    if guard_off() {
        return;
    }
    let tools = Tools::new();
    let root = tools.dir().display().to_string();
    fs::create_dir(tools.dir().join("zero")).unwrap();
    tools.write("folders", &folders.replace("ROOT", &root));
    tools.write("act", "");
    let sample = sample(&format!("sh '{root}/act'"));
    gate(&tools, &sample, 0);
    let doc = gate(&tools, &sample, 0);
    let contract = &doc["rungs"][3]["details"]["commands"]["targets"][0];
    assert!(contract["reused"]["origin"].is_string(), "{contract:#}");
    tools.write("act", &act(&root));
    // Only the test's own input changes, so the command keeps the key of its stored pass.
    sample.write("verdict.txt", "again\n");
    let doc = gate(&tools, &sample, 1);
    assert_eq!(statuses(&doc), ["passed", "passed", "passed", "failed"]);
}

#[test]
fn a_test_that_changes_the_settings_of_mise_is_seen_by_the_check_rung() {
    switched_by_a_test("ROOT/one\n", |root| {
        format!("cat '{root}/later' > '{root}/folders'")
    });
}

/// Mise lists the same folders, and starts the program that came into the earlier one.
#[test]
fn a_test_that_installs_a_program_is_seen_by_the_check_rung() {
    switched_by_a_test("ROOT/zero\nROOT/one\n", |root| {
        format!("cp '{root}/two/{TOOL}' '{root}/zero/{TOOL}'")
    });
}

/// The gate asks what mise sets when it looks for the pass of the lint command, which then changes
/// it. No file that mise lists tells of that.
#[test]
fn a_command_that_changes_what_mise_sets_is_seen_by_the_check_rung() {
    if guard_off() {
        return;
    }
    let tools = Tools::new();
    let root = tools.dir().display().to_string();
    tools.configures("[env]\nFLAVOUR = 'one'\n", &[]);
    tools.sets("{\"FLAVOUR\": \"one\"}");
    tools.write("act", "");
    let sample = quiet_with(&format!("sh '{root}/act'"));
    gate(&tools, &sample, 0);
    // Only the lint command's own file changes each time, so the check command keeps its key.
    let reused = |text: &str| {
        sample.write("app/s", text);
        let doc = gate(&tools, &sample, 0);
        let check = &doc["rungs"][3]["details"]["commands"]["targets"][0];
        check["reused"]["origin"].is_string()
    };
    assert!(reused("again\n"));
    tools.write("act", &format!("sed -i s/one/two/ '{root}/sets'"));
    assert!(!reused("once more\n"));
}

/// Someone switches the tool while the gate looks for passes.
#[test]
fn a_switch_of_the_tool_before_a_look_at_its_command_reuses_no_pass() {
    if guard_off() {
        return;
    }
    let (sample, tools) = (quiet_sample(), Tools::new());
    gate(&tools, &sample, 0);
    tools.start_count();
    gate(&tools, &sample, 0);
    let asks = tools.count("mise", "bin-paths");
    for asked in 0..asks {
        tools.start_count();
        tools.write("switch", &asked.to_string());
        let doc = gate(&tools, &sample, 1);
        assert_eq!(statuses(&doc)[3], "failed", "after {asked}: {doc}");
    }
}

/// Each check has its own boundary and the project sets its fail-fast policy.
#[test]
fn a_gate_with_four_boundaries_asks_git_and_mise_once_per_answer() {
    if guard_off() {
        return;
    }
    let sample = Sample::new();
    let root = sample.dir.path();
    let _ = fs::remove_dir_all(root.join(".fastgate"));
    sample.write(".fastgate/fastgate.yaml", "checks: { fail-fast: false }\n");
    sample.write(
        ".fastgate/boundaries/app.yaml",
        "paths: [verdict.txt, app/**]\ncustom:\n  \
         tests: { type: test, run: [/bin/sh, -c, 'test \"$(cat verdict.txt)\" = pass'], reads: [] }\n",
    );
    sample.write(
        ".fastgate/boundaries/s.yaml",
        "paths: [app/s]\ncustom:\n  \
         ok: { type: lint, run: [/bin/sh, -c, 'test \"$(cat app/s)\" = ok'], reads: [] }\n",
    );
    sample.write(
        ".fastgate/boundaries/t.yaml",
        "paths: [app/t]\ncustom:\n  \
         ok: { type: typecheck, run: [/bin/sh, -c, 'test \"$(cat app/t)\" = ok'], reads: [] }\n",
    );
    sample.write(
        ".fastgate/boundaries/contract.yaml",
        &format!(
            "paths: [app/contract]\ncustom:\n  \
             tool: {{ type: check, run: [{TOOL}, app/contract], reads: [] }}\n"
        ),
    );
    sample.write("verdict.txt", "pass\n");
    sample.write("app/s", "ok\n");
    sample.write("app/t", "ok\n");
    sample.write("app/contract", "ok\n");
    commit(root, "quiet gate with four boundaries");
    check_calls(&sample);
}

fn one_fresh_command() -> Sample {
    let sample = quiet_sample();
    sample.write(
        APP,
        "paths: [verdict.txt]\ncustom:\n  tests: { type: test, run: ['true'], reads: [] }\n",
    );
    command_at(
        &sample,
        ("contract", "check", "app/contract"),
        "test -s app/contract",
    );
    sample.write("app/second", "ok\n");
    unit(&sample, "second", "check", "second");
    let path = super::command_units::boundary("contract");
    let text = fs::read_to_string(sample.dir.path().join(&path)).unwrap();
    sample.write(&path, &format!("{text}    reuse: false\n"));
    commit(sample.dir.path(), "a check apart from lint and tests");
    sample
}

/// The last command runs afresh each time. All earlier commands have passes. A person
/// breaking lint at any Git inventory up to the final one must still stop the gate.
#[test]
fn a_gate_with_one_fresh_command_shares_looks_and_sees_edits_through_the_last_one() {
    use super::worker::{edit_at, git_calls, recording_git};

    let sample = one_fresh_command();
    let calls = tempfile::tempdir().unwrap();
    let path = recording_git(calls.path());
    let env = [("PATH", path.as_str())];
    gate_with_env(&sample, &["--all"], 0, &env);
    fs::write(calls.path().join("git.calls"), "").unwrap();
    sample.write("app/contract", "first\n");
    let doc = gate_with_env(&sample, &["--all"], 0, &env);
    let unit = |i: usize| &doc["rungs"][i]["details"]["commands"]["targets"][0];
    assert!(unit(0)["reused"]["origin"].is_string() && unit(1)["reused"]["origin"].is_string());
    assert_eq!(unit(3)["cache"]["state"], "fresh", "{doc:#}");
    let asked = git_calls(calls.path());
    let lists = |call: &String| call.contains(" --stage --cached --others ");
    let last = asked.iter().rposition(lists).expect("a final inventory");
    let lint = sample.dir.path().join("app/s");
    let edit = format!("echo bad > '{}'", lint.display());
    for nth in (1..=last + 1).rev().step_by(6) {
        sample.write("app/contract", &format!("change {nth}\n"));
        edit_at(calls.path(), nth, &edit);
        let out = sample.run_env(&["gate", "--all", "--json"], &[super::LIGHT_JOBS, env[0]]);
        assert_eq!(fs::read_to_string(&lint).unwrap(), "bad\n", "call {nth}");
        assert!(matches!(super::code(&out), 1 | 3), "call {nth}: {out:?}");
        sample.write("app/s", "ok\n");
    }
    let tracked = asked.iter().filter(|line| lists(line)).count();
    let ignored = asked
        .iter()
        .filter(|line| line.contains("--directory --ignored"))
        .count();
    assert!(
        tracked <= 10 && ignored <= 7,
        "{tracked} tracked, {ignored} ignored"
    );
}
