//! The frame as a user meets it: help, typos, errors as text and as JSON, exit codes and panics.

use crate::common;
use crate::common::{Sample, code, stderr, stdout};

#[test]
fn bare_fast_gate_prints_the_short_help_and_exits_2() {
    let out = Sample::new().run(&[]);
    assert_eq!(
        code(&out),
        2,
        "a gate that calls fast-gate with no command must fail"
    );
    let text = stdout(&out);
    assert!(text.contains("Start here:"), "{text}");
    assert!(
        stderr(&out).starts_with("error[FG1006]: "),
        "{}",
        stderr(&out)
    );
    let short = Sample::new().run(&["-h"]);
    assert_eq!(code(&short), 0);
    assert_eq!(text, stdout(&short));
    assert!(
        text.lines().count() <= 40,
        "-h is longer than one screen:\n{text}"
    );
}

#[test]
fn version_prints_in_every_spelling() {
    let s = Sample::new();
    for flag in ["--version", "-V"] {
        let out = s.run(&[flag]);
        assert_eq!(code(&out), 0);
        assert_eq!(
            stdout(&out),
            format!("fast-gate {}\n", env!("CARGO_PKG_VERSION"))
        );
    }
}

#[test]
fn json_may_be_given_twice() {
    let (doc, out) = Sample::new().json(&["explain", "FG1001", "--json"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["code"]["code"], "FG1001");
}

#[test]
fn parser_help_on_a_command_never_prints_a_topic() {
    let (doc, out) = Sample::new().json(&["home", "--help"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["entry"]["path"], "home");
    assert!(doc.get("topic").is_none(), "{doc:#}");
}

#[test]
fn an_extra_argument_is_fg1001_as_its_long_form_says() {
    let out = Sample::new().run(&["explain", "FG1001", "FG1002"]);
    assert_eq!(code(&out), 2);
    let err = stderr(&out);
    assert!(err.starts_with("error[FG1001]: "), "{err}");
    assert!(err.contains("`FG1002` is extra"), "{err}");
    assert!(err.contains("= note: usage: fast-gate explain"), "{err}");
}

#[test]
fn a_bad_value_keeps_the_allowed_values() {
    let (doc, out) = Sample::new().json(&["__crash", "nowhere"]);
    assert_eq!(code(&out), 2);
    let notes = doc["diagnostics"][0]["notes"].to_string();
    assert!(notes.contains("main, thread, late"), "{notes}");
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
fn help_json_on_a_command_prints_its_catalog_entry_with_its_variables() {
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
fn a_panic_anywhere_is_reported_and_exits_70() {
    let s = Sample::new();
    for place in ["main", "thread", "late"] {
        let out = s.run(&["__crash", place]);
        assert_eq!(code(&out), 70, "{place}");
        let err = stderr(&out);
        assert!(
            err.starts_with("error[FG1900]: fast-gate "),
            "{place}: {err}"
        );
        assert!(err.contains("report it"), "{place}: {err}");
        assert!(!err.contains("RUST_BACKTRACE"), "{place}: {err}");
    }
    let err = stderr(&s.run(&["__crash", "thread"]));
    assert!(err.contains("on thread `crash`"), "{err}");
}

#[test]
fn under_json_a_panic_is_one_document_with_backtraces_on_or_off() {
    let s = Sample::new();
    for backtrace in ["0", "1", "full"] {
        for place in ["main", "thread", "late"] {
            let out = s.run_env(
                &["__crash", place, "--json"],
                &[("RUST_BACKTRACE", backtrace)],
            );
            let what = format!("{place} with RUST_BACKTRACE={backtrace}");
            assert_eq!(code(&out), 70, "{what}");
            assert!(out.stderr.is_empty(), "{what}: {}", stderr(&out));
            let doc: serde_json::Value =
                serde_json::from_slice(&out.stdout).expect("one JSON document");
            assert_eq!(doc["exit_code"], 70, "{what}");
            assert_eq!(doc["diagnostics"][0]["code"], "FG1900", "{what}");
            assert_eq!(doc["diagnostics"][0]["exit_class"], "crashed", "{what}");
        }
    }
}

#[test]
fn text_mode_with_backtraces_on_adds_rusts_own_report() {
    let out = Sample::new().run_env(&["__crash"], &[("RUST_BACKTRACE", "1")]);
    assert_eq!(code(&out), 70);
    let err = stderr(&out);
    assert!(err.contains("panicked at"), "{err}");
    assert!(err.contains("error[FG1900]"), "{err}");
}

#[test]
fn help_is_for_where_the_parser_stopped() {
    let s = Sample::new();
    let (doc, out) = s.json(&["--help", "explain"]);
    assert_eq!(code(&out), 0);
    assert!(doc.get("catalog").is_some(), "{doc:#}");
    assert!(doc.get("entry").is_none(), "{doc:#}");
    let text = stdout(&s.run(&["--help", "explain"]));
    assert!(
        text.contains("Start here:"),
        "root help, as clap prints it: {text}"
    );
    let (doc, _) = s.json(&["home", "--help", "status"]);
    assert_eq!(doc["entry"]["path"], "home");
    let (doc, out) = s.json(&["-hV", "explain"]);
    assert_eq!(code(&out), 0);
    assert!(
        doc.get("catalog").is_some(),
        "clap acts on -h first: {doc:#}"
    );
}

#[test]
fn a_hidden_command_is_never_suggested_or_described() {
    let s = Sample::new();
    let out = s.run(&["crash"]);
    assert_eq!(code(&out), 2);
    assert!(!stderr(&out).contains("__crash"), "{}", stderr(&out));
    let out = s.run(&["help", "__crash"]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).starts_with("error[FG1004]: "),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_missing_command_lists_the_ones_that_fit() {
    let s = Sample::new();
    let (doc, out) = s.json(&[]);
    assert_eq!(code(&out), 2);
    let notes = doc["diagnostics"][0]["notes"].to_string();
    let (catalog, _) = s.json(&["help"]);
    let top: Vec<&str> = catalog["catalog"]["commands"]
        .as_array()
        .expect("commands")
        .iter()
        .filter_map(|c| c["path"].as_str())
        .filter(|p| !p.contains(' '))
        .collect();
    let want = format!("commands: {}", top.join(", "));
    assert!(notes.contains(&want), "{notes} lacks {want}");
    let out = s.run(&["home"]);
    assert_eq!(code(&out), 2);
    let err = stderr(&out);
    assert!(err.starts_with("error[FG1006]: "), "{err}");
    assert!(err.contains("status"), "{err}");
}

#[test]
fn a_reader_that_stops_after_one_line_ends_fast_gate_quietly() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    let s = Sample::new();
    for json in [false, true] {
        let mut args = vec!["__flood", "1024"];
        if json {
            args.push("--json");
        }
        let whole = s.run(&args);
        assert!(
            whole.stdout.len() >= 1024 * 1024,
            "{args:?} printed only {} bytes, which a pipe may hold whole",
            whole.stdout.len()
        );
        let mut child = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
            .args(&args)
            .current_dir(s.dir.path())
            .env_clear()
            .env("FASTGATE_HOME", s.home.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn");
        let mut first = String::new();
        BufReader::new(child.stdout.take().expect("stdout"))
            .read_line(&mut first)
            .expect("one line");
        assert!(!first.is_empty());
        let out = child.wait_with_output().expect("wait");
        assert_eq!(code(&out), 0, "{args:?}: {}", stderr(&out));
        assert!(out.stderr.is_empty(), "{args:?}: {}", stderr(&out));
    }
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
