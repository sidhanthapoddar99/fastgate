//! A gate that stored passes answer on every rung ends before it asks the queue. The look can say
//! that all is green or nothing at all: whatever else it meets goes to the worker.

use super::{CONFIG, Sample, Value, fs, project, report, report_with_env};
use crate::analysis::gate::command_units::unit_at;
use crate::analysis::gate::worker::{edit_at, git_calls, recording_git};
use crate::common::busy::{Busy, piped, tickets};
use crate::common::{LIGHT_JOBS, assert_json_exit, commit, conforms, interrupt::output_within};
use std::process::Command;
use std::time::Duration;

const GATE: [&str; 3] = ["gate", "--all", "--json"];
/// A command unit of each rung beside the tests, with the index of its rung.
const COMMANDS: [(usize, &str, &str); 3] = [
    (0, "style", "lint"),
    (1, "shapes", "typecheck"),
    (3, "layout", "check"),
];

/// Native and command units on every rung, after a gate that stored the pass of each.
fn stored(more: &str) -> Sample {
    let units = COMMANDS.map(|(_, name, rung)| unit_at(name, rung, &format!("notes/{name}.txt")));
    stored_as(format!("{CONFIG}{}{more}", units.concat()))
}

fn stored_as(config: String) -> Sample {
    let sample = project();
    let root = sample.dir.path();
    for (_, name, _) in COMMANDS {
        sample.write(&format!("notes/{name}.txt"), "ok\n");
    }
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    commit(root, "a unit of each kind");
    let doc = report(&sample, &["gate", "--all"], 0);
    assert!(doc["lease"].is_string(), "{doc:#}");
    sample
}

/// fastgate on the sample's one queue, with the fixture's own toolchain.
fn kept(sample: &Sample, args: &[&str]) -> Command {
    let mut command = sample.kept_command();
    let home = sample.home.path();
    let own = [
        ("HOME", home.to_owned()),
        ("RUSTUP_HOME", home.join(".rustup")),
    ];
    command.args(args).envs(own).envs([LIGHT_JOBS]);
    command
}

type State = fn(&Value) -> Value;

fn command(doc: &Value, rung: usize) -> &Value {
    &doc["rungs"][rung]["details"]["commands"]["targets"][0]
}

#[test]
fn an_unchanged_gate_ends_while_another_run_holds_the_machine() {
    let sample = stored("");
    // The environment of the held run, which its keys hold.
    let first = kept(&sample, &GATE).output();
    assert_json_exit(&first.unwrap(), 0);
    let busy = Busy::new(&sample);
    let before = tickets(&sample);
    let run = piped(&mut kept(&sample, &GATE));
    let why = "the gate did not end while the machine was held";
    let doc = assert_json_exit(&output_within(run, Duration::from_secs(20), why), 0);
    assert_eq!(tickets(&sample), before, "{doc:#}");
    assert!(doc["lease"].is_null(), "{doc:#}");
    conforms(&sample, &["gate"], &doc);
    let rungs = doc["rungs"].as_array().unwrap();
    assert!(rungs.iter().all(|rung| rung["status"] == "passed"));
    for (rung, name, _) in COMMANDS {
        let command = command(&doc, rung);
        assert_eq!(command["name"], name, "{doc:#}");
        assert!(!command["reused"].is_null(), "{doc:#}");
    }

    sample.write("notes/shapes.txt", "bad\n");
    let (run, ticket) = busy.waiting_for(&mut kept(&sample, &GATE));
    assert_eq!(ticket["who"]["target"], "gate", "{ticket}");
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 1);
    assert_eq!(doc["rungs"][1]["status"], "failed", "{doc:#}");
    assert!(doc["lease"].is_string(), "{doc:#}");
}

/// The fixture's config with a test target that only an edit of `notes/layout.txt` reaches.
fn config_with_test_apart() -> String {
    let (config, _) = CONFIG.split_once("[target.format]").unwrap();
    let config = config
        .replace(
            "command = [\"true\"]\nboundary = 'lane-test'",
            "command = [\"true\"]\nboundary = 'other'",
        )
        .replace("follows = [\"test\"]", "boundary = 'lane-test'");
    format!("{config}\n[boundary.other]\npaths = ['notes/layout.txt']\n")
}

/// The folders that the rungs of every gate left in the logs, one for each run of theirs.
fn rung_runs(sample: &Sample) -> usize {
    let logs = fs::read_dir(sample.home.path().join("fastgate/logs"));
    let projects = logs.expect("the logs").flatten();
    let entries = projects.filter_map(|project| fs::read_dir(project.path()).ok());
    let runs = entries.flatten().flatten();
    runs.filter(|run| run.path().is_dir() && run.file_name() != "logs")
        .count()
}

/// The look finds passes for every rung but the last. The worker reports them, so the look itself
/// leaves no run behind.
#[test]
fn a_look_that_ends_at_the_last_rung_records_no_run() {
    let style = unit_at("style", "lint", "notes/style.txt");
    let shapes = unit_at("shapes", "check", "notes/shapes.txt");
    let sample = stored_as(config_with_test_apart() + &style + &shapes);
    let gate = |edited: &[&str]| {
        for name in edited {
            let path = sample.dir.path().join(name);
            let text = fs::read_to_string(path).unwrap();
            sample.write(name, &format!("{text}\n"));
        }
        let before = rung_runs(&sample);
        let doc = report(&sample, &["gate", "--changed"], 0);
        assert!(doc["lease"].is_string(), "{doc:#}");
        (command(&doc, 0).clone(), rung_runs(&sample) - before)
    };
    let (_, runs) = gate(&["notes/style.txt", "notes/shapes.txt"]);
    assert!(runs > 0);
    let (style, again) = gate(&["notes/shapes.txt"]);
    assert!(!style["reused"].is_null(), "{style:#}");
    assert_eq!(again, runs);
}

/// Such a unit keeps no pass, so every gate runs it and no gate says green without it.
#[test]
fn a_unit_that_always_runs_still_runs_in_an_unchanged_gate() {
    let always = "\n[target.always]\nboundary = 'lane-style'\nrunner = 'command'\nrung = 'check'\ncommand = ['/bin/sh', '-c', 'echo ran >> .git/always']\ncache-inputs = 'never'\n";
    let sample = stored(always);
    let doc = report(&sample, &["gate", "--all"], 0);
    assert!(doc["lease"].is_string(), "{doc:#}");
    let ran = fs::read_to_string(sample.dir.path().join(".git/always")).unwrap();
    assert_eq!(ran.lines().count(), 2, "{doc:#}");
}

/// The gate's look draws a sample, and the worker, which draws none of its own, must run it. The
/// change reaches no test, because a target drawn there would end the look before the others.
#[test]
fn a_unit_drawn_for_a_sample_by_the_gates_look_runs_fresh_after_the_wait() {
    let config = config_with_test_apart();
    let style = unit_at("style", "lint", "notes/style.txt");
    let native = |doc: &Value| doc["rungs"][0]["details"]["units"][0]["cache"]["state"].clone();
    let commands = |doc: &Value| command(doc, 0)["cache"]["state"].clone();
    let cases: [(String, &str, State); 2] = [
        (config.clone(), "src/child.rs", native),
        (config + &style, "notes/style.txt", commands),
    ];
    for (config, edited, state) in cases {
        let sample = stored_as(config);
        let text = fs::read_to_string(sample.dir.path().join(edited)).unwrap();
        sample.write(edited, &format!("{text}\n"));
        let marks = tempfile::tempdir().unwrap();
        let draw = marks.path().join("draw");
        let env = [("FG_TEST_DRAW_SAMPLES", draw.to_str().unwrap())];
        let gate = ["gate", "--changed", "--json"];
        let run = || kept(&sample, &gate).envs(env).output().unwrap();
        assert_json_exit(&run(), 0);
        let doc = assert_json_exit(&run(), 0);
        assert!(doc["lease"].is_null(), "{edited}: {doc:#}");
        let busy = Busy::new(&sample);
        fs::write(&draw, "").unwrap();
        let (run, _) = busy.waiting_for(kept(&sample, &gate).envs(env));
        fs::remove_file(&draw).unwrap();
        busy.free();
        let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
        assert_eq!(state(&doc), "sampled", "{edited}: {doc:#}");
    }
}

/// The edit breaks the lint rung. It lands before one Git call after another, up to the last that
/// compares the files, and no gate that could still have seen it is green.
#[test]
fn an_edit_at_any_moment_of_the_look_is_never_a_green_gate() {
    let sample = stored("");
    let calls = tempfile::tempdir().unwrap();
    let path = recording_git(calls.path());
    let env = [("PATH", path.as_str())];
    report_with_env(&sample, &["gate", "--all"], 0, &env);
    fs::write(calls.path().join("git.calls"), "").unwrap();
    let doc = report_with_env(&sample, &["gate", "--all"], 0, &env);
    assert!(doc["lease"].is_null(), "{doc:#}");
    let asked = git_calls(calls.path());
    // Git compares what the files hold with the commit here, and an edit after it is a later one.
    let compares = |call: &String| call.contains(" diff --raw ") && !call.contains(" --cached ");
    let last = asked.iter().rposition(compares).expect("Git compares");
    assert!(asked.iter().position(compares) < Some(last), "{asked:#?}");
    let source = sample.dir.path().join("src/lib.rs");
    let kept = fs::read_to_string(&source).unwrap();
    let edit = format!("echo '// bad-type' >> '{}'", source.display());
    // Six moments apart, back from the last one, because each is a whole gate.
    for nth in (1..=last + 1).rev().step_by(6) {
        edit_at(calls.path(), nth, &edit);
        let output = sample.run_env(&GATE, &[LIGHT_JOBS, env[0]]);
        assert_ne!(fs::read_to_string(&source).unwrap(), kept, "call {nth}");
        let said = String::from_utf8_lossy(&output.stdout);
        let call = &asked[nth - 1];
        assert_ne!(output.status.code(), Some(0), "call {nth}, {call}: {said}");
        fs::write(&source, &kept).unwrap();
    }
}
