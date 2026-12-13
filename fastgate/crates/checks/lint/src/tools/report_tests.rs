//! Each tool's report read whole against its exit code, the way a unit's run reads it: the tool's
//! own report first, then the warning limit.

use crate::parse::{Report, Warnings, agrees, read_native};
use crate::tool::meaning;
use fastgate_diag::findings::finding::Place;
use fastgate_diag::findings::finding::{Finding, Level};
use fastgate_exec::process::capture::Output;
use fastgate_workspace::check::{Mode, Tool};
use std::path::Path;

/// The report a unit's run reads from `out`, with the warning limit `warnings`.
pub(crate) fn read_with(
    tool: Tool,
    mode: Mode,
    out: &Output,
    place: Place<'_>,
    warnings: Warnings,
) -> Result<Report, String> {
    read_native(tool, mode, out, place)?.finish(warnings)
}

/// As [`read_with`], with the limit a unit with no arguments has.
pub(crate) fn read(
    tool: Tool,
    mode: Mode,
    out: &Output,
    place: Place<'_>,
) -> Result<Report, String> {
    read_with(tool, mode, out, place, Warnings::of(tool, &[]))
}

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
    let valid = stderr.replace(
        "   no place here",
        "   ,-[other.ts:2:1]\n `----\nError occurred when checking code style in the above files.",
    );
    let stdout = "Checking formatting...\n";
    let valid =
        read(Tool::Oxfmt, Mode::Check, &out(2, stdout, &valid), place()).expect("two blocks");
    assert_eq!(valid.findings.len(), 2);
    let error = read(Tool::Oxfmt, Mode::Check, &out(2, stdout, stderr), place())
        .expect_err("unplaced block");
    assert!(
        error.contains("a formatter error has no location"),
        "{error}"
    );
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
    let fixture = include_str!("../../tests/fixtures/mypy-2.4.1-syntax.jsonl");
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

#[test]
fn every_tool_accounts_for_stderr_before_a_clean_exit_can_pass() {
    let secret = "unexpected diagnostic with a private token";
    for (tool, stdout) in [
        (Tool::Ruff, "[]"),
        (Tool::Mypy, ""),
        (
            Tool::Ty,
            r#"{"version":"2.1.0","runs":[{"tool":{"driver":{"name":"ty"}},"results":[]}]}"#,
        ),
        (Tool::Oxlint, r#"{"diagnostics":[],"number_of_files":1}"#),
        (
            Tool::Oxfmt,
            include_str!("../../tests/fixtures/oxfmt-0.80.0-check-clean.txt"),
        ),
        (Tool::Tsc, ""),
    ] {
        let why = read(tool, Mode::Check, &out(0, stdout, secret), place()).expect_err(tool.name());
        assert!(!why.contains(secret), "{why}");
    }
}

#[test]
fn a_formatter_cannot_report_clean_and_no_target_together() {
    let stdout = include_str!("../../tests/fixtures/oxfmt-0.80.0-check-clean.txt");
    let no_target = "Expected at least one target file. All matched files may have been excluded by ignore rules.";
    assert!(
        read(
            Tool::Oxfmt,
            Mode::Check,
            &out(0, stdout, no_target),
            place()
        )
        .is_err()
    );
}

#[test]
fn oxlints_warning_count_and_exit_must_agree_in_both_directions() {
    let stdout = r#"{"diagnostics":[{"message":"w","filename":"a.ts","severity":"warning"}],"number_of_files":1}"#;
    for (exit, limit) in [(1, 1), (0, 0)] {
        let out = out(exit, stdout, "");
        assert!(
            read_with(
                Tool::Oxlint,
                Mode::Check,
                &out,
                place(),
                Warnings { limit: Some(limit) }
            )
            .is_err()
        );
    }
}

#[test]
fn malformed_report_errors_keep_secrets_out_of_the_cause() {
    let secret = "this text must stay out of the cause";
    let json = format!(
        r#"{{"diagnostics":[{{"message":"m","severity":"{secret}","filename":"a.ts"}}],"number_of_files":1}}"#
    );
    let why =
        read(Tool::Oxlint, Mode::Check, &out(1, &json, ""), place()).expect_err("bad severity");
    assert!(!why.contains(secret), "{why}");
    let why = read(Tool::Tsc, Mode::Check, &out(1, secret, ""), place()).expect_err("bad line");
    assert!(!why.contains(secret), "{why}");
}

#[test]
fn a_mypy_error_with_a_hint_or_a_repeat_is_a_finding() {
    let source = "LOG:  Found source:           BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\nLOG:  Parsing a.py (a)\nLOG:  Found 1 SCCs; largest has 1 nodes\n";
    let summary = |errors: usize| {
        format!("{source}LOG:  Build finished in 0.1 seconds with 1 modules, and {errors} errors\n")
    };
    let missing = r#"{"file": "a.py", "line": 1, "column": 0, "end_line": 1, "end_column": 1, "message": "Cannot find implementation or library stub for module named \"nothere\"", "hint": "See https://mypy.readthedocs.io/en/stable/running_mypy.html#missing-imports", "code": "import-not-found", "severity": "error"}"#;
    let told = read(
        Tool::Mypy,
        Mode::Check,
        &out(1, missing, &summary(2)),
        place(),
    )
    .expect("mypy counts the hint as an error of its own");
    assert_eq!(told.findings.len(), 1);
    assert!(told.findings[0].message.contains("missing-imports"));
    // Fewer errors than findings, or errors with nothing printed, is a report nobody can trust.
    for (stdout, errors) in [(missing, 0), ("", 1)] {
        let refused = out(1, stdout, &summary(errors));
        assert!(read(Tool::Mypy, Mode::Check, &refused, place()).is_err());
    }
}

#[test]
fn a_mypy_build_summary_must_agree_with_what_it_printed() {
    let source = "LOG:  Found source:           BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\n";
    let clean = format!(
        "{source}LOG:  Found 1 SCCs; largest has 1 nodes\nLOG:  Build finished in 0.1 seconds with 1 modules, and 0 errors\n"
    );
    assert_eq!(
        read(Tool::Mypy, Mode::Check, &out(0, "", &clean), place())
            .expect("native report")
            .sources,
        ["a.py"]
    );
    let mismatch =
        format!("{source}LOG:  Build finished in 0.1 seconds with 1 modules, and 2 errors\n");
    assert!(read(Tool::Mypy, Mode::Check, &out(0, "", &mismatch), place()).is_err());
    assert!(read(Tool::Mypy, Mode::Check, &out(0, "", source), place()).is_err());
}

#[test]
fn oxlint_rejects_zero_coordinates_before_they_reach_sarif() {
    for (line, column) in [(0, 1), (1, 0)] {
        let stdout = format!(
            r#"{{"diagnostics":[{{"message":"w","filename":"a.ts","severity":"warning","labels":[{{"span":{{"line":{line},"column":{column}}}}}]}}],"number_of_files":1}}"#
        );
        let why = read(Tool::Oxlint, Mode::Check, &out(0, &stdout, ""), place())
            .expect_err("invalid location");
        assert!(why.contains("invalid oxlint location"));
    }
}

#[test]
fn mypy_cannot_finish_clean_with_fewer_modules_than_sources() {
    let source = "LOG:  Found source: BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\n";
    for progress in [
        "LOG:  Build finished in 0.001 seconds with 0 modules, and 0 errors\n",
        "LOG:  Loaded graph with arbitrary text\nLOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\n",
        "LOG:  Parsing arbitrary text\nLOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\n",
    ] {
        assert!(
            read(
                Tool::Mypy,
                Mode::Check,
                &out(0, "", &format!("{source}{progress}")),
                place()
            )
            .is_err()
        );
    }
}

#[test]
fn mypy_rejects_bailouts_and_unstructured_progress_on_a_clean_exit() {
    let source = "LOG:  Found source: BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\n";
    let summary = "LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\n";
    let malformed_source = "LOG:  Found source: BuildSource(path='a.py', module=garbage)\n";
    for records in [
        format!("{source}LOG:  Bailing due to parse errors\n"),
        format!("{source}LOG:  Processing unexpected crash text\n"),
        malformed_source.to_owned(),
    ] {
        let output = out(0, "", &format!("{records}{summary}"));
        assert!(read(Tool::Mypy, Mode::Check, &output, place()).is_err());
    }
}

#[test]
fn typescript_progress_moves_from_diagnostics_to_inventory_once() {
    let first = "a.ts(1,1): error TS2322: bad type\n  More detail.\n";
    // tsc lists each source by its absolute path, which on Windows starts with a drive.
    let drive = if cfg!(windows) { "C:" } else { "" };
    let inventory = format!("{drive}/p/a.ts\n{drive}/p/lib.ts\n");
    let report = read(
        Tool::Tsc,
        Mode::Check,
        &out(1, &format!("{first}{inventory}"), ""),
        place(),
    )
    .expect("diagnostics then inventory");
    assert_eq!(report.findings.len(), 1);
    assert_eq!(report.sources.len(), 2);
    for late in ["/p/a.ts(1,1): error TS2322: bad type\n", "  Late detail.\n"] {
        let output = out(1, &format!("{first}{inventory}{late}"), "");
        let error = read(Tool::Tsc, Mode::Check, &output, place()).expect_err("late diagnostic");
        assert!(error.contains("a diagnostic follows the TypeScript inventory"));
    }
    assert!(
        read(
            Tool::Tsc,
            Mode::Check,
            &out(0, "  No diagnostic.\n", ""),
            place()
        )
        .is_err()
    );
}

#[test]
fn mypy_graph_receipt_freezes_roots_and_agrees_with_the_summary() {
    let graph = "LOG:  Loaded graph with 1 nodes (0.001 sec)\n";
    let source = "LOG:  Found source: BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\n";
    let summary = "LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\n";
    let valid = out(0, "", &format!("{source}{graph}{summary}"));
    assert!(read(Tool::Mypy, Mode::Check, &valid, place()).is_ok());
    for text in [
        format!("{source}{graph}{graph}{summary}"),
        format!("{graph}{source}{summary}"),
        format!(
            "{source}{graph}{}",
            summary.replace("1 modules", "2 modules")
        ),
    ] {
        assert!(read(Tool::Mypy, Mode::Check, &out(0, "", &text), place()).is_err());
    }
}

#[test]
fn mypy_completion_counts_distinct_roots_and_parsed_imports() {
    let inventory = "LOG:  Found source: BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\nLOG:  Parsing a.py (a)\nLOG:  Parsing helper.py (helper)\n";
    let summary = "LOG:  Build finished in 0.001 seconds with 2 modules, and 0 errors\n";
    let valid = out(0, "", &format!("{inventory}{summary}"));
    assert!(read(Tool::Mypy, Mode::Check, &valid, place()).is_ok());
    for count in [1, 3] {
        let invalid = out(
            0,
            "",
            &format!(
                "{inventory}{}",
                summary.replace("2 modules", &format!("{count} modules"))
            ),
        );
        assert!(read(Tool::Mypy, Mode::Check, &invalid, place()).is_err());
    }
}

#[test]
fn ruff_progress_requires_a_real_timestamp_and_a_complete_message_shape() {
    let files = "[2026-11-29][16:20:00][ruff::diagnostics][DEBUG] Checking: a.py\n[2026-11-29][16:20:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms\n";
    let known = "[2026-11-29][16:20:00][ruff::resolve][DEBUG] Using configuration file (via cwd) at: /p/ruff.toml";
    assert!(
        read(
            Tool::Ruff,
            Mode::Check,
            &out(0, "[]", &format!("{known}\n{files}")),
            place()
        )
        .is_ok()
    );
    for note in [
        known.replace("2026-11-29", "2026-02-30"),
        known.replace("16:20:00", "99:99:99"),
        known.replace("(via cwd) at: /p/ruff.toml", "arbitrary text"),
        known.replace(" (via cwd) at: /p/ruff.toml", ""),
    ] {
        assert!(
            read(
                Tool::Ruff,
                Mode::Check,
                &out(0, "[]", &format!("{note}\n{files}")),
                place()
            )
            .is_err()
        );
    }
}

#[test]
fn mypy_must_use_one_path_for_each_module_it_counts() {
    let root = "LOG:  Found source: BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\n";
    let summary = "LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\n";
    for record in [
        "LOG:  Found source: BuildSource(path='b.py', module='a', has_text=False, base_dir='.', followed=False)\n",
        "LOG:  Parsing b.py (a)\n",
    ] {
        let output = out(0, "", &format!("{root}{record}{summary}"));
        let error = read(Tool::Mypy, Mode::Check, &output, place()).expect_err("contradiction");
        assert!(error.contains("more than one path for the same module"));
    }
    let parsed = format!("LOG:  Parsing {} (a)\n", place().cwd.join("a.py").display());
    let output = out(0, "", &format!("{root}{parsed}{summary}"));
    assert!(read(Tool::Mypy, Mode::Check, &output, place()).is_ok());
}

#[test]
fn mypy_cannot_alias_a_module_through_a_parent_component() {
    let summary = "LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\n";
    let root = "LOG:  Found source: BuildSource(path='a.py', module='a', has_text=False, base_dir='.', followed=False)\n";
    let parsing = "LOG:  Parsing link/../a.py (a)\n";
    for report in [
        format!("{root}{parsing}{summary}"),
        format!("{}{summary}", root.replace("'a.py'", "'link/../a.py'")),
    ] {
        let err = read(Tool::Mypy, Mode::Check, &out(0, "", &report), place())
            .expect_err("parent component");
        assert!(err.contains("invalid mypy"));
    }
}

/// mypy 2.4.1 over a package whose `a.py` reads `b.py`, with the typeshed modules left out.
#[test]
fn mypy_with_a_cache_must_still_name_every_module_of_its_graph() {
    let source = |name: &str| {
        format!(
            "LOG:  Found source: BuildSource(path='{name}.py', module='{name}', has_text=False, base_dir='/p', followed=False)\n"
        )
    };
    let roots = source("a") + &source("b");
    let error = r#"{"file": "a.py", "line": 2, "column": 9, "message": "Incompatible types", "hint": null, "code": "assignment", "severity": "error"}"#;
    let fresh = "LOG:  Metadata fresh for a: file a.py\nLOG:  Metadata fresh for b: file b.py\n";
    let check = |code: i32, stdout: &str, log: &str| {
        let stderr = format!("{roots}{log}");
        read(
            Tool::Mypy,
            Mode::Check,
            &out(code, stdout, &stderr),
            place(),
        )
    };

    // A cold cache parses and writes every module.
    let cold = "LOG:  Could not load cache for a: a.meta.ff\nLOG:  Metadata not found for a\nLOG:  Parsing a.py (a)\nLOG:  Could not load cache for b: b.meta.ff\nLOG:  Metadata not found for b\nLOG:  Parsing b.py (b)\nLOG:  Loaded graph with 2 nodes (0.038 sec)\nLOG:  Found 2 SCCs; largest has 1 nodes\nLOG:  Writing b b.py b.meta.ff b.data.ff\nLOG:  Cached module b has changed interface\nLOG:  Build finished in 0.297 seconds with 2 modules, and 0 errors\n";
    assert_eq!(check(0, "", cold).expect("a cold cache").cached, 0);

    // A warm one loads nothing, and prints the errors it kept without counting them.
    let warm = format!(
        "{fresh}LOG:  Loaded graph with 2 nodes (0.002 sec)\nLOG:  Found 2 SCCs; largest has 1 nodes\nLOG:  Build finished in 0.003 seconds with 0 modules, and 0 errors\n"
    );
    let clean = check(0, "", &warm).expect("a warm cache");
    assert_eq!((clean.cached, clean.dependencies.len()), (2, 2));
    assert_eq!(
        check(1, error, &warm).expect("a kept error").findings.len(),
        1
    );

    // A changed module is parsed again, and so is the one that reads it.
    let changed = "LOG:  Metadata fresh for a: file a.py\nLOG:  Metadata abandoned for b: file b.py has different size\nLOG:  Parsing b.py (b)\nLOG:  Loaded graph with 2 nodes (0.006 sec)\nLOG:  Scheduling SCC singleton (b) as inherently stale\nLOG:  Processing 1 fresh SCCs\nLOG:  Scheduling SCC singleton (a) as stale due to deps (b)\nLOG:  Parsing a.py (a)\nLOG:  Cached module a has same interface\nLOG:  Build finished in 0.022 seconds with 2 modules, and 1 errors\n";
    assert!(check(1, error, changed).is_ok());
    // mypy counts the line of a hint too, so its count can pass the findings here as well.
    let hinted = changed.replace("and 1 errors", "and 2 errors");
    assert_ne!(hinted, changed);
    assert!(check(1, error, &hinted).is_ok());

    let touched = warm.replace(
        "Metadata fresh for b: file b.py",
        "Updating mtime for b: file b.py, meta b.meta.ff, mtime 1797088048",
    );
    assert_eq!(check(0, "", &touched).expect("a new time").cached, 2);

    for (why, broken) in [
        (
            "a module of the graph is named by nothing",
            warm.replace("2 nodes (", "3 nodes ("),
        ),
        (
            "more modules than the graph has",
            warm.replace("with 0 modules", "with 3 modules"),
        ),
        (
            "an error it never printed",
            warm.replace("and 0 errors", "and 1 errors"),
        ),
        (
            "a fresh record with no path",
            warm.replace("for b: file b.py", "for b"),
        ),
        (
            "a cache it could not write",
            warm.replace(
                "LOG:  Found 2",
                "LOG:  Error writing cache data file b.data.ff\nLOG:  Found 2",
            ),
        ),
    ] {
        assert!(check(0, "", &broken).is_err(), "{why}");
    }
}

fn agrees_for(tool: Tool, code: i32, found: &[Finding]) -> Result<(), String> {
    agrees(meaning(tool, Mode::Check, code), code, found)
}

#[test]
fn the_exit_code_must_agree_with_the_findings() {
    let error = Finding::new(Level::Error, "e");
    let warning = Finding::new(Level::Warning, "w");
    assert!(agrees_for(Tool::Ruff, 0, &[]).is_ok());
    assert!(agrees_for(Tool::Oxlint, 0, std::slice::from_ref(&warning)).is_ok());
    assert!(agrees_for(Tool::Ruff, 1, std::slice::from_ref(&error)).is_ok());
    assert!(agrees_for(Tool::Mypy, 2, std::slice::from_ref(&error)).is_ok());
    assert!(agrees_for(Tool::Ruff, 0, std::slice::from_ref(&error)).is_err());
    assert!(agrees_for(Tool::Ruff, 1, std::slice::from_ref(&warning)).is_err());
    assert!(
        agrees_for(Tool::Ruff, 2, &[error]).is_err(),
        "2 is a config error"
    );
}

#[test]
fn a_warning_limit_lets_warnings_fail_a_run() {
    let w = Warnings::of(Tool::Oxlint, &["--max-warnings=1".to_owned()]);
    assert_eq!(w.limit, Some(1));
    let warning = Finding::new(Level::Warning, "w");
    assert!(
        w.over(Tool::Oxlint, std::slice::from_ref(&warning))
            .is_none()
    );
    assert!(w.over(Tool::Oxlint, &[warning.clone(), warning]).is_some());
    let deny = ["--deny-warnings".to_owned()];
    assert_eq!(Warnings::of(Tool::Oxlint, &deny).limit, Some(0));
    assert_eq!(Warnings::of(Tool::Ruff, &deny).limit, None);
}

#[test]
fn a_signal_is_never_a_result() {
    let out = Output {
        code: None,
        ..Output::default()
    };
    assert!(read(Tool::Ruff, Mode::Check, &out, place()).is_err());
}
