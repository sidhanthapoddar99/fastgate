//! The frame as a user meets it: help, typos, errors as text and as JSON, exit codes and panics.

mod common;

use common::{Sample, code, stderr, stdout};

#[test]
fn bare_fast_gate_prints_the_groups_on_one_screen() {
    let out = Sample::new().run(&[]);
    assert_eq!(code(&out), 0);
    let text = stdout(&out);
    assert!(text.contains("Start here:"), "{text}");
    assert!(
        text.lines().count() <= 40,
        "-h is longer than one screen:\n{text}"
    );
    assert_eq!(text, stdout(&Sample::new().run(&["-h"])));
}

#[test]
fn long_help_ends_with_the_agent_line_and_lists_exit_codes() {
    let text = stdout(&Sample::new().run(&["--help"]));
    assert!(text.contains("Exit codes:\n  0 "), "{text}");
    assert!(text.contains("  70 "), "{text}");
    assert!(text.contains("Topics (fast-gate help <topic>):"), "{text}");
    let last = text
        .lines()
        .rev()
        .find(|l| !l.is_empty())
        .unwrap_or_default();
    assert!(
        last.starts_with("Agent? Run: fast-gate help --json"),
        "{last}"
    );
}

#[test]
fn the_start_group_names_at_most_three_commands() {
    let catalog = common::catalog();
    let start = catalog["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .filter(|c| c["group"] == "start")
        .count();
    assert!((1..=3).contains(&start), "{start} commands in Start here");
}

#[test]
fn a_command_typo_names_the_closest_command_and_exits_2() {
    let out = Sample::new().run(&["explian", "FG1001"]);
    assert_eq!(code(&out), 2);
    let err = stderr(&out);
    assert!(err.starts_with("error[FG1002]: "), "{err}");
    assert!(err.contains("hint: run fast-gate explain FG1001"), "{err}");
    assert!(stdout(&out).is_empty());
}

#[test]
fn a_flag_typo_names_the_closest_flag_and_exits_2() {
    let out = Sample::new().run(&["help", "--jsn"]);
    assert_eq!(code(&out), 2);
    let err = stderr(&out);
    assert!(err.starts_with("error[FG1003]: "), "{err}");
    assert!(err.contains("hint: run fast-gate help --json"), "{err}");
}

#[test]
fn under_json_a_usage_error_is_the_document_itself() {
    let (doc, out) = Sample::new().json(&["explian"]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).is_empty(),
        "stderr must stay empty under --json"
    );
    assert_eq!(doc["ok"], false);
    assert_eq!(doc["exit_code"], 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG1002");
    assert_eq!(doc["diagnostics"][0]["exit_class"], "usage");
}

#[test]
fn json_is_never_chosen_because_output_is_piped() {
    // The test's stdout is a pipe, and the output is still text.
    let out = Sample::new().run(&["explain", "FG1001"]);
    assert!(stdout(&out).starts_with("FG1001: "), "{}", stdout(&out));
}

#[test]
fn help_json_on_a_command_prints_its_catalog_entry() {
    let (doc, out) = Sample::new().json(&["explain", "--help"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["entry"]["path"], "explain");
}

#[test]
fn an_unknown_topic_names_the_closest_and_exits_2() {
    let out = Sample::new().run(&["help", "exit-code"]);
    assert_eq!(code(&out), 2);
    let err = stderr(&out);
    assert!(err.starts_with("error[FG1004]: "), "{err}");
    assert!(err.contains("hint: run fast-gate help exit-codes"), "{err}");
}

#[test]
fn every_topic_prints() {
    let s = Sample::new();
    for topic in common::catalog()["topics"].as_array().expect("topics") {
        let name = topic["name"].as_str().expect("name");
        let out = s.run(&["help", name]);
        assert_eq!(code(&out), 0, "help {name}");
        assert!(!stdout(&out).contains("{EXIT_CODES}"), "help {name}");
    }
}

#[test]
fn a_panic_is_reported_and_exits_70() {
    let s = Sample::new();
    let out = s.run_env(&["help"], &[("FASTGATE_TEST_PANIC", "1")]);
    assert_eq!(code(&out), 70);
    let err = stderr(&out);
    assert!(err.starts_with("error[FG1900]: fast-gate "), "{err}");
    assert!(err.contains("report it"), "{err}");
    assert!(!err.contains("RUST_BACKTRACE"), "{err}");

    let out = s.run_env(&["help", "--json"], &[("FASTGATE_TEST_PANIC", "1")]);
    assert_eq!(code(&out), 70);
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
    assert_eq!(doc["exit_code"], 70);
    assert_eq!(doc["diagnostics"][0]["code"], "FG1900");
}

#[test]
fn a_closed_pipe_is_not_a_crash() {
    use std::process::{Command, Stdio};
    let s = Sample::new();
    let mut child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .args(["help", "--json"])
        .current_dir(s.dir.path())
        .env("FASTGATE_HOME", s.home.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    drop(child.stdout.take());
    let out = child.wait_with_output().expect("wait");
    assert_eq!(code(&out), 0, "{}", stderr(&out));
}
