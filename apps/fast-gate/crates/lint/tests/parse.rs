//! Each tool's report read whole against its exit code, through the public reader.

use fast_gate_lint::finding::Place;
use fast_gate_lint::parse::{Output, read};
use fast_gate_lint::{Mode, Tool};
use std::path::Path;

fn out(code: i32, stdout: &str, stderr: &str) -> Output {
    Output {
        code: Some(code),
        stdout: stdout.to_owned(),
        stderr: stderr.to_owned(),
    }
}

fn place() -> Place<'static> {
    Place {
        root: Path::new("/p"),
        cwd: Path::new("/p"),
    }
}

#[test]
fn every_formatter_error_block_must_be_placed() {
    let stderr =
        "\n  x Unexpected token\n   ,-[bad.ts:1:7]\n `----\n  x Something else\n   no place here\n";
    assert!(read(Tool::Oxfmt, Mode::Check, &out(2, "", stderr), place()).is_err());
}

#[test]
fn a_formatter_error_with_a_clean_exit_is_unreadable() {
    let stderr = "\n  x Unexpected token\n   ,-[bad.ts:1:7]\n";
    assert!(read(Tool::Oxfmt, Mode::Check, &out(0, "", stderr), place()).is_err());
}

#[test]
fn mypy_exit_2_with_a_syntax_error_is_a_finding() {
    let line = r#"{"file": "a.py", "line": 1, "column": 6, "message": "Expected a parameter", "hint": null, "code": "syntax", "severity": "error"}"#;
    let found = read(Tool::Mypy, Mode::Check, &out(2, line, ""), place()).expect("read");
    assert_eq!(found.findings[0].rule.as_deref(), Some("syntax"));
    let fixture = include_str!("fixtures/mypy-2.4.1-syntax.jsonl");
    let both = read(Tool::Mypy, Mode::Check, &out(2, fixture, ""), place()).expect("fixture");
    assert_eq!(both.findings.len(), 2);
}

#[test]
fn an_unreadable_report_is_quoted_short() {
    let long = format!("{}\n", "z".repeat(5000));
    let why = read(Tool::Tsc, Mode::Check, &out(1, &long, ""), place()).expect_err("unknown");
    assert!(why.len() < 400, "{} bytes", why.len());
    let jsonl = format!("{{\"file\": \"{}\n", "q".repeat(5000));
    let why = read(Tool::Mypy, Mode::Check, &out(1, &jsonl, ""), place()).expect_err("broken");
    assert!(why.len() < 400, "{} bytes", why.len());
}
