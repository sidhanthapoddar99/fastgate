//! Ordered targets use independent runners, steps and logs under one admission decision.

use crate::common;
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
    fs::write(sample.dir.path().join("fastgate.toml"), text).expect("target config");
}

fn order(sample: &Sample) -> String {
    fs::read_to_string(sample.dir.path().join("order")).expect("parts recorded their order")
}

#[test]
fn failure_output_names_the_part_log_when_only_capture_is_clipped() {
    let sample = Sample::new();
    config(
        &sample,
        r#"
[target.suite]
runner = "parts"
parts = ["leaf"]

[target.leaf]
runner = "command"
selection = "opt-in"
command = ["sh", "-c", "printf 'panicked at foo.rs:1:\\nboom\\nstack backtrace:\\n'; head -c 140000 /dev/zero | tr '\\0' x; printf '\\n'; exit 1"]
"#,
    );
    let (doc, out) = sample.json(&["run", "suite"]);
    assert_eq!(code(&out), 1, "{doc}");
    let report = &doc["targets"][0]["parts"][0];
    let part_log = report["log"].as_str().unwrap();
    let run_log = fs::read_to_string(doc["log"]["path"].as_str().unwrap()).unwrap();
    assert!(
        run_log.contains(&format!("part log: {part_log}")),
        "run log never named {part_log}"
    );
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
fn a_cargo_build_failure_blocks_later_parts_even_with_the_opt_out() {
    let sample = Sample::new();
    let dir = sample.dir.path();
    fs::create_dir(dir.join("src")).expect("source directory");
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='bad-part'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "compile_error!(\"compound fixture compiler failure\");\n",
    )
    .unwrap();
    fs::write(
        dir.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = 'bad-part'\nversion = '0.1.0'\n",
    )
    .unwrap();
    config(
        &sample,
        &format!(
            "[defaults]\nrust-runner = 'cargo-test'\n{}",
            PARTS.replace(
                &format!("runner = \"command\"\n{FIRST_COMMAND}"),
                "runner = \"rust\"",
            )
        ),
    );
    let out = common::fixture::run(
        dir,
        &sample.home.path().join("fastgate"),
        &["run", "mix", "--no-fail-fast", "--json"],
        &[],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("report");
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["verdict"]["state"], "red", "{doc}");
    assert!(doc["verdict"]["first_failure"].is_null(), "{doc}");
    let target = &doc["targets"][0];
    let part = &target["parts"][0];
    assert_eq!(part["status"], "failed", "{doc}");
    let part_log = part["log"].as_str().expect("failed part's build log");
    assert_ne!(part["log"], target["log"], "{doc}");
    assert_eq!(
        doc["next_action"],
        serde_json::json!({"kind": "fix", "location": part_log})
    );
    assert!(
        fs::read_to_string(part_log)
            .expect("retained part build output")
            .contains("compound fixture compiler failure")
    );
    assert_eq!(doc["targets"][0]["parts"][1]["status"], "not_run", "{doc}");
    assert_eq!(doc["targets"][0]["parts"][1]["reason"], "build_failure");
    assert!(!dir.join("order").exists());
}

#[test]
fn an_exact_case_matches_only_the_named_part_and_retains_its_scoped_id() {
    let sample = Sample::new();
    config(&sample, PARTS);
    let (doc, out) = sample.json(&["run", "mix", "--case", "second::second"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(order(&sample), "stepsecond");
    assert_eq!(doc["targets"][0]["parts"][0]["status"], "filtered", "{doc}");
    let (history, _) = sample.json(&["times", "mix"]);
    assert_eq!(
        history["cases"][0]["case_id"], "second::second",
        "{history}"
    );
}

#[test]
fn a_failed_exact_case_keeps_unselected_parts_filtered() {
    let sample = Sample::new();
    config(&sample, PARTS);
    let (doc, out) = sample.json(&["run", "mix", "--case", "first::first"]);
    assert_eq!(code(&out), 1, "{doc}");
    assert_eq!(doc["targets"][0]["parts"][1]["status"], "filtered", "{doc}");
    assert_eq!(doc["targets"][0]["parts"][2]["status"], "filtered", "{doc}");
    assert!(doc["stopped"]["untouched_parts"].is_null(), "{doc}");
    assert_eq!(order(&sample), "first");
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
    let runs = sample.home.path().join("fastgate/runs");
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
fn the_same_case_name_in_two_parts_keeps_two_histories() {
    let sample = Sample::new();
    let report = "printf '%s' \"<testsuite name='suite'><testcase classname='suite' name='same' time='0.01'/></testsuite>\" > \"$FASTGATE_JUNIT\"";
    let mut text = "[target.mix]\nrunner = 'parts'\nparts = ['a', 'b']\n".to_owned();
    for part in ["a", "b"] {
        use std::fmt::Write;
        writeln!(
            text,
            "[target.{part}]\nrunner = 'command'\nselection = 'opt-in'\njunit = true\ncommand = {}",
            serde_json::json!(["sh", "-c", report])
        )
        .unwrap();
    }
    config(&sample, &text);
    let (doc, out) = sample.json(&["run", "mix"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    let (history, _) = sample.json(&["times", "mix"]);
    let cases = history["cases"].as_array().expect("case histories");
    assert_eq!(cases.len(), 2, "{history}");
    for part in ["a::", "b::"] {
        assert!(
            cases.iter().any(|case| {
                case["case_id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with(part))
            }),
            "{history}"
        );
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

// ctl's Cargo test rung uses libtest, which has no nextest test groups.
static PARALLEL_PARTS_BARRIER: std::sync::Mutex<()> = std::sync::Mutex::new(());

const INDEPENDENT: &str = r#"
[share]
cpu = "2"
[target.mix]
runner = "parts"
parts = ["first", "second"]
[target.first]
runner = "command"
selection = "opt-in"
timeout = "45s"
command = ["sh", "-c", 'trap "touch first.finished" EXIT; touch first.ready; until test -f second.ready; do sleep .02; done; exit FIRST_EXIT']
[target.second]
runner = "command"
selection = "opt-in"
timeout = "45s"
command = ["sh", "-c", 'touch second.ready; until test -f first.ready; do sleep .02; done; SECOND_END']
"#;

fn run_with_part_barrier(sample: &Sample, args: &[&str]) -> (Value, std::process::Output) {
    let _one = PARALLEL_PARTS_BARRIER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let available = std::thread::available_parallelism().expect("read available CPUs");
    assert!(
        available.get() >= 2,
        "could not run the parallel parts fixture: slot wait needs 2 CPUs and only {available} are available"
    );
    let (doc, output) = sample.json_env(args, &[crate::common::LIGHT_JOBS]);
    for (part, peer) in [("first", "second"), ("second", "first")] {
        if !sample.dir.path().join(format!("{part}.ready")).is_file() {
            let other_waited = sample.dir.path().join(format!("{peer}.ready")).is_file();
            let situation = if other_waited {
                format!("`{peer}` started and waited for `{part}`")
            } else {
                "neither part reached its readiness marker".to_owned()
            };
            panic!(
                "could not run `{part}`: slot wait at the two-part readiness barrier, {situation}. {}",
                doc["diagnostics"]
            );
        }
    }
    (doc, output)
}

#[test]
fn independent_parts_overlap_and_keep_a_single_parent_history() {
    let sample = Sample::new();
    config(
        &sample,
        &INDEPENDENT
            .replace("FIRST_EXIT", "0")
            .replace("SECOND_END", "true"),
    );
    let (doc, out) = run_with_part_barrier(&sample, &["run", "mix"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_eq!(doc["targets"][0]["parts"][0]["name"], "first", "{doc}");
    assert_eq!(doc["targets"][0]["parts"][1]["name"], "second", "{doc}");
    assert_ne!(
        doc["targets"][0]["parts"][0]["log"],
        doc["targets"][0]["parts"][1]["log"]
    );
    let (times, _) = sample.json(&["times", "mix"]);
    let rows = times["cases"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{times}");
    assert!(rows.iter().any(|row| row["case_id"] == "first::first"));
    assert!(rows.iter().any(|row| row["case_id"] == "second::second"));
}

#[test]
fn a_parallel_part_keeps_its_pass_and_its_unmeasured_tmpdir_receipt() {
    let sample = Sample::new();
    config(
        &sample,
        &INDEPENDENT
            .replace("FIRST_EXIT", "0")
            .replace("SECOND_END", r#"mkdir -m 000 "$TMPDIR/private""#),
    );
    let (doc, out) = run_with_part_barrier(&sample, &["run", "mix"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    let parts = &doc["targets"][0]["parts"];
    assert!(parts[0]["tmpfs"].is_null(), "{doc}");
    assert_eq!(parts[1]["name"], "second", "{doc}");
    assert_eq!(parts[1]["status"], "passed", "{doc}");
    let note = &parts[1]["tmpfs"]["unmeasured"][0];
    let root = note["root"].as_str().expect("the affected root");
    assert_eq!(
        note["first_unreadable_path"],
        format!("{root}/private"),
        "{doc}"
    );
    assert!(
        note["charged_bytes"]
            .as_u64()
            .is_some_and(|bytes| bytes > 0),
        "{doc}"
    );
}

#[test]
fn fail_fast_stops_a_started_sibling_and_opt_outs_keep_it_running() {
    for mode in ["default", "--no-fail-fast", "config"] {
        let sample = Sample::new();
        let peer = if mode == "default" {
            // Leave this producer running until fail-fast retires its scope.
            "until test -f release; do sleep .02; done; touch completed"
        } else {
            "until test -f first.finished; do sleep .02; done; touch completed"
        };
        let mut source = INDEPENDENT
            .replace("FIRST_EXIT", "1")
            .replace("SECOND_END", peer);
        if mode == "config" {
            source = format!("[defaults]\nfail_fast = false\n{source}");
        }
        config(&sample, &source);
        let mut args = vec!["run", "mix"];
        if mode.starts_with("--") {
            args.push(mode);
        }
        let (doc, out) = run_with_part_barrier(&sample, &args);
        assert_eq!(code(&out), 1, "{doc}");
        let second = &doc["targets"][0]["parts"][1];
        if mode == "default" {
            assert_eq!(second["status"], "stopped", "{doc}");
            assert!(second["cases"].is_null(), "{doc}");
            assert_eq!(doc["stopped"]["first_case"], "first::first", "{doc}");
            assert!(!sample.dir.path().join("completed").exists());
        } else {
            assert_eq!(second["status"], "passed", "{doc}");
            assert!(doc["stopped"].is_null(), "{doc}");
            assert!(sample.dir.path().join("completed").exists());
        }
    }
}

#[test]
fn a_shared_prepare_uses_the_serial_route_and_reports_why() {
    let sample = Sample::new();
    config(&sample, PARTS);
    let (doc, out) = sample.json(&["run", "mix", "--no-fail-fast"]);
    assert_eq!(code(&out), 1, "{doc}");
    let diagnostics = doc["diagnostics"].as_array().unwrap();
    assert!(
        diagnostics.iter().any(|row| {
            row["code"] == "FG6015"
                && row["cause"]
                    .as_str()
                    .is_some_and(|cause| cause.contains("shared preparation for prepare"))
        }),
        "{doc}"
    );
    assert_eq!(order(&sample), "firststepsecondthird");
}

#[test]
fn a_multi_target_filter_reconciles_misses_without_serial_dispatch() {
    let sample = Sample::new();
    config(
        &sample,
        r#"
[target.mix]
runner = 'parts'
parts = ['first', 'second']
[target.first]
runner = 'command'
command = ['touch', 'first.ran']
selection = 'opt-in'
[target.second]
runner = 'command'
command = ['touch', 'second.ran']
selection = 'opt-in'
[target.other]
runner = 'command'
command = ['touch', 'other.ran']
"#,
    );
    let (doc, out) = sample.json(&["run", "mix", "other", "--filter", "second"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["cases"]["selected"], 1, "{doc}");
    assert_eq!(doc["targets"][0]["parts"][0]["status"], "filtered", "{doc}");
    assert_eq!(doc["targets"][0]["parts"][1]["status"], "passed", "{doc}");
    assert_eq!(doc["targets"][1]["status"], "no_tests", "{doc}");
    let root = sample.dir.path();
    assert!(!root.join("first.ran").exists());
    assert!(root.join("second.ran").exists());
    assert!(!root.join("other.ran").exists());

    let (none, out) = sample.json(&["run", "mix", "other", "--filter", "not-a-case"]);
    assert_eq!(code(&out), 2, "{none}");
    assert_eq!(none["cases"]["selected"], 0, "{none}");
}
