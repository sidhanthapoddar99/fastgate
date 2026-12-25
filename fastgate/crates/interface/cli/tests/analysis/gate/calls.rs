//! How often one gate asks Git and mise when nothing changed, and that it asks again once
//! something did.

use super::command_units::unit;
use super::{CONFIG, Sample, commit, fixture, gate_with_env, guard_off, statuses};
use crate::common::tools::{TOOL, Tools};
use serde_json::Value;
use std::fs;

/// A command on the check rung that runs mise's tool, in a boundary of its own, so an edit of the
/// test's files leaves its pass alone.
fn contract() -> String {
    format!(
        "\n[boundary.lane-contract]\npaths = ['app/contract']\n[target.contract]\n\
         boundary = 'lane-contract'\nrunner = 'command'\nrung = 'check'\n\
         command = ['{TOOL}', 'app/contract']\ncache-inputs = 'declared'\nreads = ['app/contract']\n"
    )
}

fn with_config(sample: Sample, config: &str) -> Sample {
    sample.write("app/contract", "ok\n");
    sample.write("fastgate.toml", config);
    commit(sample.dir.path(), "a command on the check rung");
    sample
}

fn gate(tools: &Tools, sample: &Sample, expected: i32) -> Value {
    gate_with_env(sample, &["--all"], expected, &[("PATH", &tools.path)])
}

/// The gate's sample with [`contract`] and the test command `test`.
fn sample(test: &str) -> Sample {
    let config = CONFIG.replace("test \\\"$(cat verdict.txt)\\\" = pass", test);
    with_config(fixture(), &(config + &contract()))
}

/// The command that [`unit`] gives the lint rung here.
const PASSES: &str = "test \\\"$(cat app/s)\\\" = ok";

/// The gate's sample with [`contract`] and a command on each native rung. The fixture's native
/// tools are scripts, which run every time, and here every rung answers from its pass.
fn quiet_sample() -> Sample {
    quiet_with(PASSES)
}

/// The same with `lint` as the command on the lint rung, which reads `app/s`.
fn quiet_with(lint: &str) -> Sample {
    let native = CONFIG.find("[target.app-lint]").unwrap();
    let mut config = CONFIG[..native].to_owned() + &contract();
    let sample = fixture();
    for (name, rung) in [("s", "lint"), ("t", "typecheck")] {
        config += &unit(name, rung, name);
        sample.write(&format!("app/{name}"), "ok\n");
    }
    assert!(config.contains(PASSES), "{config}");
    with_config(sample, &config.replace(PASSES, lint))
}

#[test]
fn an_unchanged_gate_asks_git_and_mise_once_for_each_answer() {
    if guard_off() {
        return;
    }
    let (sample, tools) = (quiet_sample(), Tools::new());
    gate(&tools, &sample, 0);
    tools.start_count();
    let doc = gate(&tools, &sample, 0);
    assert_eq!(statuses(&doc), ["passed"; 4]);
    let (git, mise) = (tools.read("git"), tools.read("mise"));
    assert_eq!(tools.count("mise", "which"), 0, "{mise}");
    // The gate looks at its tests and its worker at the commands of three rungs. A second look
    // confirms each of them, and asks no version manager again.
    let looks = 4;
    assert!(tools.count("mise", "bin-paths") <= looks, "{mise}");
    for (words, most) in [
        // The gate and its worker each select once, and each first look starts from a listing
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

/// The gate looks at its tests and at the commands of three rungs, and each look asks mise which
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
    assert_eq!(asks(), [4, 1], "{}", tools.read("mise"));
    tools.grows(variables);
    assert_eq!(asks(), [4, 4], "{}", tools.read("mise"));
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

/// Task E2 (new form): an unchanged new-form gate asks Git once for its listing per look, with
/// no extra `ls-files` or `rev-parse` from `behind::look`.
#[test]
fn an_unchanged_new_form_gate_asks_git_and_mise_once_for_each_answer() {
    if guard_off() {
        return;
    }
    let sample = Sample::new();
    let root = sample.dir.path();
    let _ = fs::remove_dir_all(root.join(".fastgate"));
    let _ = fs::remove_file(root.join("fastgate.toml"));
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
    commit(root, "new-form quiet gate");
    let tools = Tools::new();
    gate(&tools, &sample, 0);
    tools.start_count();
    let doc = gate(&tools, &sample, 0);
    assert_eq!(statuses(&doc), ["passed"; 4], "{doc:#}");
    let (git, mise) = (tools.read("git"), tools.read("mise"));
    assert_eq!(tools.count("mise", "which"), 0, "{mise}");
    let looks = 4;
    assert!(tools.count("mise", "bin-paths") <= looks, "{mise}");
    for (words, most) in [
        ("--stage --cached --others", 2 + looks),
        ("--directory --ignored", 2 * looks),
        ("--verify --quiet HEAD", 2),
        ("diff --raw", 4),
        ("rev-parse --is-inside-work-tree", 2 + 2 * looks),
        ("ls-files -z --cached --others", 0),
        ("ls-files --stage", 0),
    ] {
        let calls = tools.count("git", words);
        assert!(calls <= most, "{words}: {calls} calls, over {most}:\n{git}");
    }
    assert!(!git.lines().any(|call| call.ends_with("ls-files -z")));
}
