//! What a gate shows while it runs. Its tests are a run of their own, which
//! `execution::hanging` looks at. Here are the units of its other rungs, and the gate that has
//! nothing to show.

use super::command_units::command_at;
use super::{Sample, code, fifo, fixture, guard_off};
use crate::common::busy::until_beside;
use crate::common::{LIGHT_JOBS, commit, conforms, interrupt, stderr, stdout};
use serde_json::{Value, json};
use std::fs;

/// The report and the kept run count each kind once, including the project's own check.
#[test]
fn a_whole_run_counts_the_core_time_of_every_kind() {
    if guard_off() {
        return;
    }
    let sample = super::command_units::with_command_units();
    let doc = super::gate(&sample, &[], 0);
    let mut total = 0;
    for name in ["lint", "types", "checks"] {
        let kind = crate::common::kinds::kind(&doc, name);
        total += kind["cpu_ms"]
            .as_u64()
            .unwrap_or_else(|| panic!("{name} has no CPU time"));
    }
    assert!(total > 0, "the tools used CPU time");
    let test = crate::common::kinds::row(&doc, "app.tests");
    let Some(cpu) = test["cpu_ms"].as_u64() else {
        assert!(doc["threads_used"].is_null() && doc["effective_width"].is_null());
        return;
    };
    assert!(
        doc["threads_used"].is_number() && doc["effective_width"].is_number(),
        "{doc}"
    );
    let id = doc["short_id"].as_str().expect("a kept run");
    let (saved, out) = sample.json(&["analyze", "run", id]);
    assert_eq!(code(&out), 0, "{saved}");
    let cost = &saved["run"]["cost"];
    assert_eq!(cost["core"]["ms"], total + cpu, "{cost}");
    assert!(cost["utilisation"].is_number(), "{cost}");
}

/// The gate fixture with a unit on the lint and on the typecheck rung that waits, once it runs.
/// Clippy's own name on one rung is that of a test target.
fn paused() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    for name in ["lint", "types"] {
        fifo(&root.join(format!(".git/{name}.release")));
    }
    let waits = "touch .git/lint.ready; cat .git/lint.release";
    let style = ("style", "lint", "app/style.txt");
    let judges = format!(r#"{waits}; test "$(cat app/style.txt)" = ok"#);
    command_at(&sample, style, &judges);
    let tsc = fs::read_to_string(root.join("app/tsc")).unwrap().replace(
        "echo check >>",
        "touch \"$top/.git/types.ready\"; cat \"$top/.git/types.release\"; echo check >>",
    );
    fs::write(root.join("app/tsc"), tsc).unwrap();
    fs::write(root.join("app/style.txt"), "ok\n").unwrap();
    commit(root, "units that wait");
    sample
}

/// The name, the rung and the state of each row that the queue shows of the one run.
fn rows(sample: &Sample) -> Value {
    let (doc, out) = sample.json(&["queue"]);
    assert_eq!(code(&out), 0, "{doc}");
    conforms(sample, &["queue"], &doc);
    let targets = doc["queue"]["running"][0]["targets"].as_array();
    let row = |target: &Value| json!([target["name"], target["rung"], target["state"]]);
    targets.into_iter().flatten().map(row).collect()
}

/// Waits until the queue shows `row`, because the news of a unit's start goes through two processes.
fn shows(gate: &mut std::process::Child, sample: &Sample, row: &Value) -> Value {
    let mut seen = Value::Null;
    until_beside(gate, "the queue shows the unit", || {
        seen = rows(sample);
        seen.as_array().is_some_and(|rows| rows.contains(row))
    });
    seen
}

#[test]
fn the_queue_shows_the_unit_that_a_gate_runs_and_a_stop_names_it() {
    if guard_off() {
        return;
    }
    let sample = paused();
    let git = sample.dir.path().join(".git");
    let mut gate = sample.command();
    gate.args(["run", "--json"]).env(LIGHT_JOBS.0, LIGHT_JOBS.1);
    let tests = json!(["app.tests", null, "queued"]);
    let types = |state: &str| json!(["app.typecheck", "typecheck", state]);
    let out = interrupt::interrupt_after_inspecting_barrier(
        &mut gate,
        &git.join("lint.ready"),
        |child| {
            let seen = shows(child, &sample, &json!(["style.ok", "lint", "running"]));
            let seen = seen.as_array().unwrap();
            assert!(seen.contains(&tests), "{seen:?}");
            assert!(!seen.contains(&types("running")), "{seen:?}");
            fs::write(git.join("lint.release"), []).unwrap();
            let seen = shows(child, &sample, &types("running"));
            let ended = [
                json!(["style.ok", "lint", "passed"]),
                json!(["scripts.lint", "lint", "passed"]),
            ];
            let seen = seen.as_array().unwrap();
            assert!(ended.iter().all(|row| seen.contains(row)), "{seen:?}");
        },
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 130, "{doc:#}");
    conforms(&sample, &["run"], &doc);
    let notes = doc["diagnostics"][0]["notes"].as_array();
    let ran: Vec<_> = (notes.into_iter().flatten())
        .filter_map(|note| note.as_str()?.strip_prefix("ran until the stop: "))
        .collect();
    assert_eq!(ran.len(), 1, "{doc:#}");
    assert!(
        ran[0].starts_with("typecheck app.typecheck, for "),
        "{ran:?}"
    );
}

/// Only its first line and its result, because nothing of it ran.
#[test]
fn a_gate_that_stored_passes_answer_prints_no_progress() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let run = || {
        let out = sample.run_env(&["run"], &[LIGHT_JOBS]);
        let said = stdout(&out);
        assert_eq!(code(&out), 0, "{said}{}", stderr(&out));
        let before = said.lines().take_while(|line| !line.contains(": green · "));
        before.map(str::to_owned).collect::<Vec<_>>()
    };
    run();
    let again = run();
    assert_eq!(again.len(), 1, "{again:?}");
    let begins = "fastgate run: lint, types, tests and checks · 1 check with tests · ";
    assert!(again[0].starts_with(begins), "{again:?}");
}
