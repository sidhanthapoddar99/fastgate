//! Smoke tests that run the built `fastgate` binary.

use std::process::{Command, Output};

fn run(arg: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_fastgate"))
        .arg(arg)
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
    use rustix::fs::{Mode, OFlags};
    use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
    use std::io::Read;
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).expect("a pseudo-terminal");
    grantpt(&master).expect("grant it");
    unlockpt(&master).expect("unlock it");
    let name = ptsname(&master, Vec::new()).expect("its name");
    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let terminal =
        std::fs::File::from(rustix::fs::open(name.as_c_str(), flags, Mode::empty()).expect("open"));
    let s = crate::common::Sample::new();
    let mut cmd = s.command();
    cmd.stdin(terminal.try_clone().expect("a second handle"))
        .stdout(terminal)
        .stderr(std::process::Stdio::piped());
    let child = cmd.spawn().expect("the binary starts");
    // The child now holds the only handles to the terminal, so the reader ends when it exits.
    drop(cmd);
    let mut screen = std::fs::File::from(master);
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = screen.read(&mut buf) {
            out.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&out).into_owned()
    });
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

/// The long help documents the shorthand; `-h` stays within one screen.
#[test]
fn the_root_help_documents_the_delta_git_shorthand() {
    let stdout = String::from_utf8(run("--help").stdout).expect("utf-8 output");
    assert!(
        stdout
            .contains("Shorthands:\n  --delta-git <REF>  Same as fastgate gate --delta-git <REF>"),
        "{stdout}"
    );
}

#[test]
fn the_root_help_documents_the_git_shorthand() {
    let stdout = String::from_utf8(run("--help").stdout).expect("utf-8 output");
    assert!(
        stdout.contains("  --git <NAME>       Same as fastgate gate --git <NAME>\n"),
        "{stdout}"
    );
}

/// `--delta-git` is one of the gate's selections, so clap refuses it beside another, in the gate
/// form and in the root shorthand, before any Git runs.
#[test]
fn delta_git_with_another_selection_is_a_usage_error() {
    let s = crate::common::Sample::new();
    for other in [&["--all"][..], &["--changed"], &["--delta", "HEAD"]] {
        for form in [
            &["gate", "--delta-git", "HEAD~1"][..],
            &["--delta-git", "HEAD~1"],
        ] {
            let words: Vec<&str> = form.iter().chain(other).copied().collect();
            let (doc, out) = s.json(&words);
            assert_eq!(crate::common::code(&out), 2, "{words:?}: {doc}");
            assert_eq!(doc["command"], "gate", "{words:?}: {doc}");
            let cause = doc["diagnostics"][0]["cause"].as_str().unwrap_or_default();
            assert!(cause.contains("--delta-git"), "{words:?}: {doc}");
        }
    }
}

#[test]
fn bare_fastgate_with_only_root_flags_still_needs_a_command() {
    let s = crate::common::Sample::new();
    let (doc, out) = s.json(&[]);
    assert_eq!(crate::common::code(&out), 2, "{doc}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG1006", "{doc}");
}
