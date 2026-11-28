//! Smoke tests that run the built `fast-gate` binary.

use std::process::{Command, Output};

fn run(arg: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .arg(arg)
        .output()
        .expect("the fast-gate binary runs")
}

#[test]
fn version_prints_the_package_version() {
    let out = run("--version");
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).expect("utf-8 output");
    assert_eq!(stdout, format!("fast-gate {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn help_prints_one_line() {
    let out = run("--help");
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).expect("utf-8 output");
    assert_eq!(stdout.lines().count(), 1, "help was: {stdout:?}");
    assert!(stdout.contains("later stages"));
}
