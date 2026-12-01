//! Smoke tests that run the built `fast-gate` binary.

use std::process::{Command, Output};

fn run(arg: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .arg(arg)
        .output()
        .expect("the fast-gate binary runs")
}

#[test]
fn help_lists_the_commands() {
    let out = run("--help");
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).expect("utf-8 output");
    for command in ["help", "explain", "schema"] {
        assert!(
            stdout.contains(&format!("  {command} ")),
            "help was: {stdout:?}"
        );
    }
}

#[test]
fn bare_fast_gate_without_a_terminal_prints_the_help_and_the_view_refuses() {
    let s = crate::common::Sample::new();
    let out = s.run(&[]);
    assert_eq!(
        crate::common::code(&out),
        2,
        "a gate that calls fast-gate bare must fail"
    );
    let stdout = crate::common::stdout(&out);
    assert!(stdout.contains("Usage:"), "the short help: {stdout}");
    let out = s.run(&["tui"]);
    assert_eq!(
        crate::common::code(&out),
        3,
        "no terminal means it could not run"
    );
    let stderr = crate::common::stderr(&out);
    assert!(stderr.contains("FG1015"), "{stderr}");
    assert!(stderr.contains("fast-gate status --machine"), "{stderr}");
}
