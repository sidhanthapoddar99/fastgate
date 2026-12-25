//! Ordered targets use independent runners, steps and logs under one admission decision.

pub(super) mod roots;

use crate::common::{Sample, code};
use serde_json::Value;
use std::fs;

const PARTS: &str = r#"
[target.mix]
runner = "parts"
parts = ["first", "second", "third"]

[target.first]
selection = "opt-in"
runner = "command"
command = ["sh", "-c", "printf first >> \"$FASTGATE_RUN_DIR/order\"; cp \"$FASTGATE_RUN_DIR/order\" order; exit 1"]

[target.second]
selection = "opt-in"
runner = "command"
command = ["sh", "-c", "test -f \"$FASTGATE_RUN_DIR/fixture\" && printf second >> \"$FASTGATE_RUN_DIR/order\" && cp \"$FASTGATE_RUN_DIR/order\" order"]
needs = ["prepare"]

[target.third]
selection = "opt-in"
runner = "command"
command = ["sh", "-c", "printf third >> \"$FASTGATE_RUN_DIR/order\" && cp \"$FASTGATE_RUN_DIR/order\" order"]
needs = ["prepare"]

[step.prepare]
command = ["sh", "-c", "touch \"$FASTGATE_RUN_DIR/fixture\" && printf step >> \"$FASTGATE_RUN_DIR/order\""]
"#;
const FIRST_COMMAND: &str = r#"command = ["sh", "-c", "printf first >> \"$FASTGATE_RUN_DIR/order\"; cp \"$FASTGATE_RUN_DIR/order\" order; exit 1"]"#;

fn config(sample: &Sample, text: &str) {
    crate::common::write_project(sample.dir.path().join("fastgate.toml"), text)
        .expect("target config");
}

fn order(sample: &Sample) -> String {
    fs::read_to_string(sample.dir.path().join("order")).expect("parts recorded their order")
}

#[test]
fn a_red_part_stops_by_default_and_both_opt_outs_preserve_order_and_shared_steps() {
    for mode in ["default", "--no-fail-fast", "config"] {
        let sample = Sample::new();
        let text = if mode == "config" {
            format!("[defaults]\nfail_fast = false\n{PARTS}")
        } else {
            PARTS.to_owned()
        };
        config(&sample, &text);
        let mut args = vec!["run", "mix"];
        if mode.starts_with("--") {
            args.push(mode);
        }
        let (doc, out) = sample.json(&args);
        assert_eq!(code(&out), 1, "{doc}");
        if mode == "default" {
            assert_stop(&doc);
            assert_eq!(order(&sample), "first");
        } else {
            assert!(doc["stopped"].is_null(), "{doc}");
            assert_eq!(order(&sample), "firststepsecondthird");
            let parts = doc["targets"][0]["parts"].as_array().expect("part reports");
            assert_eq!(parts[1]["cases"]["passed"], 1, "{doc}");
            assert_eq!(parts[2]["cases"]["passed"], 1, "{doc}");
            assert_eq!(doc["steps"].as_array().unwrap().len(), 1);
            let diagnostics = doc["diagnostics"].as_array().unwrap();
            assert!(
                diagnostics.iter().any(|row| {
                    row["code"] == "FG6015"
                        && row["cause"]
                            .as_str()
                            .is_some_and(|cause| cause.contains("shared preparation for prepare"))
                }),
                "the serial route says why: {doc}"
            );
        }
    }
}

fn assert_stop(doc: &Value) {
    let stop = &doc["stopped"];
    assert_eq!(stop["target"], "mix", "{doc}");
    assert_eq!(stop["first_case"], "first::first", "{doc}");
    assert_eq!(
        stop["untouched_parts"],
        serde_json::json!(["second", "third"])
    );
    let parts = doc["targets"][0]["parts"].as_array().expect("part reports");
    assert_eq!(parts[1]["status"], "not_run");
    assert_eq!(parts[1]["reason"], "case_failure");
    assert!(parts[1]["cases"].is_null());
    assert_eq!(doc["failures"][0]["log"], parts[0]["log"]);
}

#[test]
fn a_could_not_run_part_blocks_later_parts_even_with_the_opt_out() {
    let sample = Sample::new();
    config(
        &sample,
        &PARTS.replace(
            FIRST_COMMAND,
            "command = [\"/no-such-fastgate-test-command\"]",
        ),
    );
    let (doc, out) = sample.json(&["run", "mix", "--no-fail-fast"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["targets"][0]["parts"][1]["status"], "not_run", "{doc}");
    assert_eq!(doc["targets"][0]["parts"][1]["reason"], "could_not_run");
    assert!(!sample.dir.path().join("order").exists());
}

#[test]
fn a_preexisting_link_at_the_parent_log_cannot_truncate_a_project_file() {
    let sample = Sample::new();
    let keep = sample.dir.path().join("keep");
    fs::write(&keep, "keep").expect("project fixture");
    // All leaves use one serial recipe so the first step can plant the parent log
    // link before the runner opens it.
    let config_text = PARTS
        .replace("[target.mix]", "[target.mix]\nneeds = ['plant', 'prepare']")
        .replace("needs = [\"prepare\"]\n", "")
        + r#"
[step.plant]
command = ["sh", "-ec", 'echo log-link-ready; until test -f link-planted; do sleep .02; done']
"#;
    config(&sample, &config_text);
    let mut child = sample
        .command()
        .args(["run", "mix", "--json"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = sample.home.path().join("fastgate/logs");
    let log = super::graph_queue::await_prepare_log(&mut child, &runs, "plant", "log-link-ready");
    let linked = log.map(|log| std::os::unix::fs::symlink(&keep, log.with_file_name("mix.log")));
    fs::write(sample.dir.path().join("link-planted"), []).unwrap();
    let out = child.wait_with_output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    linked
        .unwrap_or_else(|| panic!("the prepare did not reach its log-link barrier: {doc}"))
        .unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("the log"));
    assert_eq!(fs::read_to_string(keep).unwrap(), "keep");
    assert!(!sample.dir.path().join("order").exists());
}

#[test]
fn shared_stage_is_private_and_removed_after_success_or_failure() {
    // Cleanup has to restore write access, while the memory watcher can still count the files.
    let config_text = r#"
[target.mix]
runner = "parts"
parts = ["use-stage"]
needs = ["stage"]

[step.stage]
command = ["sh", "-ec", 'printf "stage-path=%s\n" "$FASTGATE_RUN_DIR"; printf "fixture input" > "$FASTGATE_RUN_DIR/raw"']

[target.use-stage]
runner = "command"
selection = "opt-in"
command = ["sh", "-c", 'test "$(cat "$FASTGATE_RUN_DIR/raw")" = "fixture input" || exit 2; chmod 500 "$FASTGATE_RUN_DIR"; exit "$FIXTURE_EXIT"']
"#;
    for expected in ["0", "1"] {
        let sample = Sample::new();
        config(&sample, config_text);
        let out = sample.run_env(&["run", "mix", "--json"], &[("FIXTURE_EXIT", expected)]);
        let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(code(&out).to_string(), expected, "{doc}");
        let log = fs::read_to_string(doc["steps"][0]["log"].as_str().unwrap()).unwrap();
        let stage = log
            .lines()
            .find_map(|line| line.strip_prefix("stage-path="))
            .unwrap();
        let path = std::path::Path::new(stage);
        let evidence = doc["run_dir"].as_str().unwrap();
        assert!(!path.starts_with(evidence), "{path:?} inside {evidence}");
        assert!(!path.exists(), "{path:?} survived the run");
        assert!(!std::path::Path::new(evidence).join("raw").exists());
    }
}

#[test]
fn later_parts_refuse_a_retargeted_parent_step_output() {
    let sample = Sample::new();
    config(
        &sample,
        r#"
[target.mix]
runner = "parts"
parts = ["redirect", "consume"]
needs = ["prepare"]

[step.prepare]
command = ["sh", "-ec", 'test "$(cat prepared)" = original; echo prepared-once']
outputs = ["prepared"]

[target.redirect]
runner = "command"
selection = "opt-in"
command = ["sh", "-c", 'test "$(cat prepared)" = original && echo changed > replacement && rm prepared && ln -s replacement prepared']

[target.consume]
runner = "command"
selection = "opt-in"
command = ["sh", "-c", "cat prepared > consumed"]
"#,
    );
    let root = sample.dir.path();
    fs::write(root.join("prepared"), "original\n").unwrap();
    let (doc, out) = sample.json(&["run", "mix"]);
    assert_eq!(code(&out), 3, "{doc}");
    let parts = &doc["targets"][0]["parts"];
    assert_eq!(parts[0]["status"], "passed", "{doc}");
    assert_eq!(parts[1]["status"], "not_run", "{doc}");
    assert!(doc.to_string().contains("different location"), "{doc}");
    let log = fs::read_to_string(doc["steps"][0]["log"].as_str().unwrap()).unwrap();
    assert_eq!(
        log.lines().filter(|line| *line == "prepared-once").count(),
        1
    );
    assert!(!root.join("consumed").exists());
}
