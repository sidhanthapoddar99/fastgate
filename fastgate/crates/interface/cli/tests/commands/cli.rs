//! Smoke tests that run the built `fastgate` binary.

use crate::common::terminal::{pair, read_screen};
use std::process::{Command, Output};

/// Root help looks at the starting agent's skill folders, so it gets a home of its own.
fn run(arg: &str) -> Output {
    let home = tempfile::tempdir().expect("a home");
    Command::new(env!("CARGO_BIN_EXE_fastgate"))
        .arg(arg)
        .env("HOME", home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME")
        .output()
        .expect("the fastgate binary runs")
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

/// A script's empty command fails even when stdin and stdout are a terminal: it runs in the
/// script's process group, here the test's, so it does not lead the terminal's foreground job.
#[test]
fn a_scripts_empty_command_prints_the_help_on_a_terminal_too() {
    let (master, terminal) = pair(None);
    let terminal = std::fs::File::from(terminal);
    let s = crate::common::Sample::new();
    let mut cmd = s.command();
    cmd.stdin(terminal.try_clone().expect("a second handle"))
        .stdout(terminal)
        .stderr(std::process::Stdio::piped());
    let child = crate::common::busy::Running::new(cmd.spawn().expect("the binary starts"));
    // The child now holds the only handles to the terminal, so the reader ends when it exits.
    drop(cmd);
    let reader = read_screen(master);
    let out = child.wait_with_output().expect("it ends");
    let shown = reader.join().expect("the terminal's output");
    assert_eq!(out.status.code(), Some(2), "an empty command must fail");
    assert!(
        shown.contains("Usage:"),
        "the short help, not the view: {shown}"
    );
}

#[test]
fn bare_fastgate_without_a_terminal_prints_the_help_and_the_view_refuses() {
    let s = crate::common::Sample::new();
    let out = s.run(&[]);
    assert_eq!(
        crate::common::code(&out),
        2,
        "a gate that calls fastgate bare must fail"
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
    assert!(stderr.contains("fastgate status --machine"), "{stderr}");
}

/// The long help documents the worktree shorthand.
#[test]
fn the_root_help_documents_the_git_shorthand() {
    let stdout = String::from_utf8(run("--help").stdout).expect("utf-8 output");
    assert!(
        stdout.contains("  --git <NAME>  Same as fastgate gate --git <NAME>\n"),
        "{stdout}"
    );
}

#[test]
fn delta_with_another_selection_is_a_usage_error() {
    let s = crate::common::Sample::new();
    for other in ["--all", "--changed"] {
        let words = ["gate", "--delta", "HEAD~1", other];
        let (doc, out) = s.json(&words);
        assert_eq!(crate::common::code(&out), 2, "{words:?}: {doc}");
        assert_eq!(doc["command"], "gate", "{words:?}: {doc}");
        let cause = doc["diagnostics"][0]["cause"].as_str().unwrap_or_default();
        assert!(cause.contains("--delta"), "{words:?}: {doc}");
    }
}

#[test]
fn bare_fastgate_with_only_root_flags_still_needs_a_command() {
    let s = crate::common::Sample::new();
    let (doc, out) = s.json(&[]);
    assert_eq!(crate::common::code(&out), 2, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG1006", "{doc}");
}
