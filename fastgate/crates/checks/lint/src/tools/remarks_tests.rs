//! What a tool, or the program that starts it, writes to stderr beside its answer.

use super::report_tests::{out, place, read};
use fastgate_workspace::check::Tool;

/// A tool that names its files on stderr has proved nothing with a remark alone.
#[test]
fn a_remark_beside_a_clean_exit_is_no_proof() {
    let secret = "a remark with a private token";
    for (tool, stdout) in [
        (Tool::Ruff, "[]"),
        (Tool::Mypy, ""),
        (
            Tool::Ty,
            r#"{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"ty"}},"results":[]}]}"#,
        ),
    ] {
        let why = read(tool, &out(0, stdout, secret), place()).expect_err(tool.name());
        assert!(!why.contains(secret), "{why}");
    }
}

/// Node writes one when a variable asks for a feature that will go, and each tool has some for its
/// settings.
#[test]
fn a_remark_ends_no_check_whose_answer_is_whole() {
    let remark = "(node:7) ExperimentalWarning: a feature may go\n(Use `node --trace-warnings` to show it)\nwarning: an old option\n";
    let mypy = "LOG:  Found source: BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\nLOG:  Build finished in 0.1 seconds with 1 modules, and 0 errors\n";
    for (tool, stdout, stderr) in [
        (Tool::Mypy, "", mypy),
        (
            Tool::Oxlint,
            r#"{"diagnostics":[],"number_of_files":1}"#,
            "",
        ),
        (
            Tool::Oxfmt,
            include_str!("../../tests/fixtures/oxfmt-0.80.0-check-clean.txt"),
            "",
        ),
        (Tool::Tsc, "", ""),
    ] {
        for said in [format!("{remark}{stderr}"), format!("{stderr}{remark}")] {
            let read = read(tool, &out(0, stdout, &said), place());
            read.unwrap_or_else(|why| panic!("{}: {why}", tool.name()));
        }
    }
    let broken = "  x Unexpected token\n   ,-[bad.ts:1:7]\n `----\nError occurred when checking code style in the above files.\n";
    let found = out(
        2,
        "Checking formatting...\n",
        &format!("{remark}{broken}{remark}"),
    );
    let report = read(Tool::Oxfmt, &found, place()).expect("the error and its place");
    assert_eq!(report.findings.len(), 1);
}
