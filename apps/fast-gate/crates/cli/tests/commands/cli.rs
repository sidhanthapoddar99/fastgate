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
