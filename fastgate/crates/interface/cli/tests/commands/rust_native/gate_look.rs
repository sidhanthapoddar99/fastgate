//! A gate that stored passes answer on every rung ends before it asks the queue. The look can say
//! that all is green or nothing at all: whatever else it meets goes to the worker.

use super::{
    MAIN, NO_FORMAT, Sample, TYPES, UNIT, Value, app, fs, project, report, report_with_env,
};
use crate::analysis::gate::worker::{edit_at, git_calls, recording_git};
use crate::common::busy::{Busy, piped, tickets};
use crate::common::kinds::{KINDS, kind, row};
use crate::common::{LIGHT_JOBS, assert_json_exit, commit, conforms, interrupt::output_within};
use fastgate_base::test_wait::HUNG;
use std::process::Command;

const GATE: [&str; 2] = ["run", "--json"];
/// A command unit of each rung beside the tests, with the index of its rung.
const COMMANDS: [(usize, &str, &str); 3] = [
    (0, "style", "lint"),
    (1, "shapes", "typecheck"),
    (3, "layout", "check"),
];

/// The files of a config: each name below `.fastgate/`, and its text.
pub(super) type Config = Vec<(String, String)>;

/// A boundary of the file `notes/<name>.txt` with a check of `kind`, `<name>.note`, that passes
/// while that file says `ok`.
fn note(name: &str, kind: &str) -> (String, String) {
    let text = format!(
        "paths: [notes/{name}.txt]\ncustom:\n  note: {{ type: {kind}, \
         run: [/bin/sh, -c, 'test \"$(cat notes/{name}.txt)\" = ok'], reads: [] }}\n"
    );
    (format!("boundaries/{name}.yaml"), text)
}

/// The boundary `app` with these parts, and the settings of the project.
fn native(parts: &[&str]) -> Config {
    vec![
        ("fastgate.yaml".to_owned(), MAIN.to_owned()),
        ("boundaries/app.yaml".to_owned(), app(parts)),
    ]
}

/// Native and command checks on every rung, and `more` checks in the boundary `style`.
pub(super) fn every_rung(more: &str) -> Config {
    let mut config = native(&[TYPES, UNIT]);
    config.extend(COMMANDS.map(|(_, name, rung)| note(name, rung)));
    let style = config.iter_mut().find(|(file, _)| file.contains("style"));
    style.expect("the boundary").1.push_str(more);
    config
}

/// A commit with this config and these files, which no gate has seen.
pub(super) fn sample_as(config: &Config, files: &[(&str, &str)]) -> Sample {
    let sample = project();
    let root = sample.dir.path();
    for (_, name, _) in COMMANDS {
        sample.write(&format!("notes/{name}.txt"), "ok\n");
    }
    for (path, text) in files {
        sample.write(path, text);
    }
    let config: Vec<_> = config
        .iter()
        .map(|(name, text)| (&**name, &**text))
        .collect();
    sample.config(&config);
    commit(root, "a unit of each kind");
    sample
}

/// [`sample_as`], after a gate that stored the pass of each unit.
fn stored_as(config: &Config) -> Sample {
    let sample = sample_as(config, &[]);
    let doc = report(&sample, &["run"], 0);
    assert!(doc["lease"].is_string(), "{doc:#}");
    sample
}

/// fastgate on the sample's one queue, with the fixture's own toolchain.
pub(super) fn kept(sample: &Sample, args: &[&str]) -> Command {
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

/// The command unit of the rung `rung`, which stands in the boundary `name`.
fn command(doc: &Value, (rung, name): (usize, &str)) -> Value {
    row(&kind(doc, KINDS[rung]), &format!("{name}.note")).clone()
}

#[test]
fn an_unchanged_gate_ends_while_another_run_holds_the_machine() {
    let sample = stored_as(&every_rung(""));
    // The environment of the held run, which its keys hold.
    let first = kept(&sample, &GATE).output();
    assert_json_exit(&first.unwrap(), 0);
    let busy = Busy::new(&sample);
    let before = tickets(&sample);
    let run = piped(&mut kept(&sample, &GATE));
    let why = "the gate did not end while the machine was held";
    let doc = assert_json_exit(&output_within(run, HUNG, why), 0);
    assert_eq!(tickets(&sample), before, "{doc:#}");
    assert!(doc["lease"].is_null(), "{doc:#}");
    conforms(&sample, &["run"], &doc);
    let rungs = doc["kinds"].as_array().unwrap();
    assert!(rungs.iter().all(|rung| rung["status"] == "passed"));
    for (rung, name, _) in COMMANDS {
        let command = command(&doc, (rung, name));
        assert!(!command["reused"].is_null(), "{doc:#}");
    }

    sample.write("notes/shapes.txt", "bad\n");
    let (run, ticket) = busy.waiting_for(&mut kept(&sample, &GATE));
    assert_eq!(ticket["who"]["target"], "run:kinds", "{ticket}");
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 1);
    assert_eq!(kind(&doc, "types")["status"], "failed", "{doc:#}");
    assert!(doc["lease"].is_string(), "{doc:#}");
}

/// The fixture's config with a test that only an edit of `notes/layout.txt` reaches.
fn config_with_test_apart() -> Config {
    let mut config = native(&[NO_FORMAT, TYPES]);
    let other = format!("paths: [notes/layout.txt]\n{UNIT}");
    config.push(("boundaries/other.yaml".to_owned(), other));
    config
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
    let mut config = config_with_test_apart();
    config.extend([note("style", "lint"), note("shapes", "check")]);
    let sample = stored_as(&config);
    let gate = |edited: &[&str]| {
        for name in edited {
            let path = sample.dir.path().join(name);
            let text = fs::read_to_string(path).unwrap();
            sample.write(name, &format!("{text}\n"));
        }
        let before = rung_runs(&sample);
        let doc = report(&sample, &["run", "--delta", "HEAD"], 0);
        assert!(doc["lease"].is_string(), "{doc:#}");
        (command(&doc, (0, "style")), rung_runs(&sample) - before)
    };
    let (_, runs) = gate(&["notes/style.txt", "notes/shapes.txt"]);
    assert!(runs > 0);
    let (style, again) = gate(&["notes/shapes.txt"]);
    assert!(!style["reused"].is_null(), "{style:#}");
    assert_eq!(again, runs);
}

/// The gate's look draws a sample, and the worker, which draws none of its own, must run it. The
/// change reaches no test, because a target drawn there would end the look before the others.
#[test]
fn a_unit_drawn_for_a_sample_by_the_gates_look_runs_fresh_after_the_wait() {
    let config = config_with_test_apart();
    let style = vec![note("style", "lint")];
    let native = |doc: &Value| kind(&doc, "lint")["targets"][0]["cache"]["state"].clone();
    let commands = |doc: &Value| command(doc, (0, "style"))["cache"]["state"].clone();
    let cases: [(Config, &str, State); 2] = [
        (config.clone(), "src/child.rs", native),
        ([config, style].concat(), "notes/style.txt", commands),
    ];
    for (config, edited, state) in cases {
        let sample = stored_as(&config);
        let text = fs::read_to_string(sample.dir.path().join(edited)).unwrap();
        sample.write(edited, &format!("{text}\n"));
        let marks = tempfile::tempdir().unwrap();
        let draw = marks.path().join("draw");
        let env = [("FG_TEST_DRAW_SAMPLES", draw.to_str().unwrap())];
        let gate = ["run", "--delta", "HEAD", "--json"];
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
    let sample = stored_as(&every_rung(""));
    let calls = tempfile::tempdir().unwrap();
    let path = recording_git(calls.path());
    let env = [("PATH", path.as_str())];
    report_with_env(&sample, &["run"], 0, &env);
    fs::write(calls.path().join("git.calls"), "").unwrap();
    let doc = report_with_env(&sample, &["run"], 0, &env);
    assert!(doc["lease"].is_null(), "{doc:#}");
    let asked = git_calls(calls.path());
    // The gate lists the files here to look at each of them, and an edit after it is a later one.
    let lists = |call: &String| call.contains(" --stage --cached --others ");
    let last = asked.iter().rposition(lists).expect("Git lists the files");
    assert!(asked.iter().position(lists) < Some(last), "{asked:#?}");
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

/// Splitting the same commands across the gate must not multiply either Git inventory.
#[test]
fn command_rungs_share_one_pair_of_looks_and_notice_a_changed_script() {
    let lists = |together: bool| {
        let mut config = native(&[TYPES, UNIT]);
        for (_, name, rung) in COMMANDS {
            config.push(note(name, if together { "lint" } else { rung }));
        }
        config.push((
            "boundaries/extra.yaml".into(),
            "paths: [extra/**]\ncustom:\n  verify: { type: lint, \
             run: [sh, extra/test.sh], reads: [local.txt] }\n"
                .into(),
        ));
        let files = [
            ("extra/test.sh", "test -s local.txt\n"),
            (".gitignore", "local.txt\n"),
            ("local.txt", "yes\n"),
        ];
        let sample = sample_as(&config, &files);
        let calls = tempfile::tempdir().unwrap();
        let path = recording_git(calls.path());
        let gate = |exit| report_with_env(&sample, &["run"], exit, &[("PATH", &path)]);
        gate(0);
        fs::write(calls.path().join("git.calls"), "").unwrap();
        let doc = gate(0);
        assert!(doc["lease"].is_null(), "{doc:#}");
        let asked = git_calls(calls.path());
        let count = |part: &str| asked.iter().filter(|call| call.contains(part)).count();
        if !together {
            sample.write("local.txt", "");
            gate(1);
            sample.write("local.txt", "yes\n");
            gate(0);
            sample.write("extra/test.sh", "exit 1\n");
            gate(1);
        }
        (count(" --stage --cached --others "), count("--ignored"))
    };
    assert_eq!(lists(false), lists(true));
}
