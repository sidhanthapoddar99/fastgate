//! The live view on a real terminal: with no mode flag a run on a terminal shows the phase lines
//! and ends with a line per target and the verdict, in colour, and `NO_COLOR` gives the same
//! lines with no escape at all. A terminal that reports no size gets the full lines, and one 80
//! columns wide gets them folded to fit.

use crate::common::Sample;
use crate::common::terminal::{pair, read_screen};

/// Runs `fastgate` with stdout and stderr on one pseudo-terminal, `columns` wide when given and
/// with no size set otherwise, and returns its exit code and everything the terminal showed.
fn on_a_terminal(
    s: &Sample,
    args: &[&str],
    env: &[(&str, &str)],
    columns: Option<u16>,
) -> (Option<i32>, String) {
    let (master, terminal) = pair(columns.map(|c| (24, c)));
    let terminal = std::fs::File::from(terminal);
    let mut cmd = s.command();
    cmd.args(args)
        .envs(env.iter().copied())
        .stdin(std::process::Stdio::null())
        .stdout(terminal.try_clone().expect("a second handle"))
        .stderr(terminal);
    let mut child = cmd.spawn().expect("the binary starts");
    // The child now holds the only handles to the terminal, so the reader ends when it exits.
    drop(cmd);
    let reader = read_screen(master);
    let status = child.wait().expect("it ends");
    (status.code(), reader.join().expect("the terminal's output"))
}

#[test]
fn a_terminal_gets_the_live_view_and_no_color_the_same_lines_plainly() {
    let s = Sample::new();
    let (code, shown) = on_a_terminal(
        &s,
        &["run", "t"],
        &[("NO_COLOR", "1"), ("TERM", "xterm")],
        None,
    );
    assert_eq!(code, Some(0), "{shown}");
    assert!(
        !shown.contains('\u{1b}'),
        "no colour and no redraws: {shown:?}"
    );
    for want in ["Selected 1 target in", " ✓ t ", "Passed 1 target in"] {
        assert!(shown.contains(want), "no `{want}` in:\n{shown}");
    }
    assert!(
        shown.lines().any(|l| l.starts_with("log: ")),
        "the log's path stays:\n{shown}"
    );

    let colour = [("TERM", "xterm-256color"), ("COLORTERM", "truecolor")];
    let (code, shown) = on_a_terminal(&s, &["run", "t"], &colour, None);
    assert_eq!(code, Some(0), "{shown}");
    assert!(
        shown.contains("\u{1b}[38;2;"),
        "truecolor preserved across self-restart: {shown:?}"
    );
    assert!(shown.contains("Passed"), "{shown:?}");
    assert!(shown.contains('✓'), "{shown:?}");

    let (code, shown) = on_a_terminal(&s, &["run", "t"], &[("TERM", "dumb")], None);
    assert_eq!(code, Some(0), "{shown}");
    assert!(
        !shown.contains('\u{1b}'),
        "TERM=dumb preserved across self-restart: {shown:?}"
    );
    assert!(shown.contains("Passed"), "{shown:?}");
}

#[test]
fn a_red_run_on_a_terminal_marks_the_failed_target_and_names_the_next_step() {
    let s = Sample::new();
    let config = s.dir.path().join("two.toml");
    crate::common::write_project(
        &config,
        "[target.ok]\nrunner = \"command\"\ncommand = [\"true\"]\n\n\
         [target.bad]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"echo broken; exit 4\"]\n",
    )
    .expect("write");
    let config = config.to_str().expect("UTF-8");
    let args = ["run", "--no-fail-fast", "--config", config];
    let (code, shown) = on_a_terminal(&s, &args, &[("NO_COLOR", "1")], Some(80));
    assert_eq!(code, Some(1), "{shown}");
    let want = [
        " ✗ bad 1 case, 1 failed",
        " ✓ ok",
        "Failed 1 of 2 targets in",
        "next: ",
    ];
    for want in want {
        assert!(shown.contains(want), "no `{want}` in:\n{shown}");
    }
}
