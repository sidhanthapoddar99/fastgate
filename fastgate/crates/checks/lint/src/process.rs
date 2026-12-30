//! Launch native checkers with the current capture budget.

use crate::run::Control;
use fastgate_base::executable::which;
use fastgate_exec::process::capture::{ByteBudget, Failed, MAX_OUTPUT, Output, Session};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Runs `command` for at most `limit`, under the control's session and its check before each child.
/// The system places it on any core. Its own words and variables say how many threads it may use.
pub(crate) fn run(
    command: &Command,
    limit: Duration,
    control: Control<'_>,
) -> Result<Output, Failed> {
    let owned;
    let session = match control.session {
        Some(session) => session,
        None => {
            owned = Session::new()?;
            &owned
        }
    };
    let bytes = control.report_budget.map_or_else(
        || ByteBudget::new(MAX_OUTPUT),
        |budget| budget.capture_budget(),
    );
    // Some tools use colours in CI despite the environment switches. Every native reader,
    // including a language's own, receives these streams after the raw byte budget was charged.
    let mut out = session.run_checked(command, limit, bytes, control.before_child)?;
    fastgate_base::plain::strip_colours(&mut out.stdout);
    fastgate_base::plain::strip_colours(&mut out.stderr);
    Ok(out)
}

/// The child's command: `argv` started in `cwd` with `search` as its search path, the settings every
/// tool takes and then the tool's own. A version manager in front of the tool
/// only asks, whatever the tool's settings say, so a pinned version that is not installed fails and
/// nothing is downloaded.
pub(crate) fn command(
    argv: &[String],
    (search, cwd): (Option<&OsStr>, &Path),
    configure: impl FnOnce(&mut Command),
) -> Result<Command, Failed> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| Failed::Start("the launcher is empty".into()))?;
    // The start gets the file itself, because a system's own search for a bare name may use
    // fastgate's `PATH` or folder.
    let found = which(cwd, search.unwrap_or_default(), program);
    let found = found.ok_or_else(|| Failed::Start(format!("`{program}` is not on `PATH`")))?;
    let mut command = Command::new(found);
    command.args(args).current_dir(cwd);
    for name in crate::tools::removed_env() {
        command.env_remove(name);
    }
    if let Some(search) = search {
        command.env("PATH", search);
    }
    command.env("NO_COLOR", "1").env("FORCE_COLOR", "0");
    configure(&mut command);
    command.envs(fastgate_base::env::ASK_ONLY);
    Ok(command)
}

#[cfg(all(unix, test))]
mod tests {
    use super::*;
    use std::time::Instant;

    /// The search path of this process.
    fn search() -> std::ffi::OsString {
        std::env::var_os("PATH").expect("a PATH")
    }

    fn launch(
        argv: &[String],
        limit: Duration,
        configure: impl FnOnce(&mut Command),
    ) -> Result<Output, Failed> {
        let command = command(argv, (Some(&search()), Path::new(".")), configure)?;
        run(&command, limit, Control::default())
    }

    /// A stored pass holds none of these, so no tool may see one, on any system.
    #[test]
    fn a_tool_never_sees_what_a_shell_sets_for_each_process() {
        let argv = ["/usr/bin/env".to_owned()];
        let command = command(&argv, (Some(&search()), Path::new(".")), |_| {}).expect("a command");
        for name in fastgate_base::env::LAUNCHER_STRIPPED_NAMES {
            let removed =
                |(key, value): (&std::ffi::OsStr, Option<_>)| key == name && value.is_none();
            assert!(command.get_envs().any(removed), "{name}");
        }
        let shown = run(&command, Duration::from_secs(20), Control::default());
        let shown = shown.expect("the variables").stdout;
        assert!(shown.contains("NO_COLOR=1"), "{shown}");
        let names = shown.lines().filter_map(|line| line.split_once('='));
        for (name, _) in names {
            let stripped = fastgate_base::env::LAUNCHER_STRIPPED_NAMES.contains(&name);
            assert!(!stripped, "{name}: {shown}");
        }
    }

    /// macOS looks a bare name up on fastgate's own `PATH`, which may name another copy than the
    /// tool's `PATH` and its pass do.
    #[test]
    fn a_tool_starts_by_the_file_its_search_path_finds() {
        let root = tempfile::tempdir().expect("a project");
        let started = |name: &str| {
            let command = command(&[name.to_owned()], (Some(&search()), root.path()), |_| {});
            Path::new(command.expect("a command").get_program()).to_owned()
        };
        let sh = which(root.path(), &search(), "sh").expect("sh");
        assert_eq!(started("sh"), sh);
        assert!(sh.is_absolute(), "{}", sh.display());
        std::fs::create_dir(root.path().join("bin")).expect("a folder");
        std::os::unix::fs::symlink(&sh, root.path().join("bin/sh")).expect("a program");
        assert_eq!(started("bin/sh"), root.path().join("bin/sh"));
        let none = command(
            &["no-such-tool".into()],
            (Some(&search()), root.path()),
            |_| {},
        );
        assert!(
            matches!(none, Err(Failed::Start(_))),
            "no other search may find one"
        );
    }

    fn sh(script: &str, limit: Duration) -> Result<Output, Failed> {
        let argv = ["sh", "-c", script].map(str::to_owned);
        launch(&argv, limit, |_| {})
    }

    #[test]
    fn native_readers_receive_both_streams_without_colour() {
        let script = r"printf '\033[31ma\033[m\tb\n'; printf '\033[1mwarn\033[0m\n' >&2";
        let out = sh(script, Duration::from_secs(10)).expect("ran");
        assert_eq!(out.stdout, "a\tb\n");
        assert_eq!(out.stderr, "warn\n");
    }

    #[test]
    fn both_outputs_the_code_and_the_environment_come_through() {
        let argv = ["sh", "-c", "echo out $X; echo err >&2; exit 3"].map(str::to_owned);
        let out = launch(&argv, Duration::from_secs(10), |command| {
            command.env("X", "1");
        })
        .expect("ran");
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(3), "out 1\n", "err\n")
        );
    }

    #[test]
    fn a_tool_s_version_manager_only_asks_whatever_the_tool_sets() {
        let words = "echo $MISE_AUTO_INSTALL $MISE_NOT_FOUND_AUTO_INSTALL $RUSTUP_AUTO_INSTALL";
        let argv = ["sh", "-c", words].map(str::to_owned);
        let out = launch(&argv, Duration::from_secs(10), |command| {
            command.env("MISE_AUTO_INSTALL", "1");
        })
        .expect("ran");
        assert_eq!(out.stdout, "0 0 0\n");
    }

    #[test]
    fn a_missing_program_and_a_hung_one_are_failures() {
        let argv = ["fastgate-no-such-tool".to_owned()];
        let missing = launch(&argv, Duration::from_secs(5), |_| {});
        assert!(matches!(missing, Err(Failed::Start(_))));
        // The deadline includes startup, and the stop must reach the pipe-holding grandchild
        // if the launcher got as far as exec.
        let limit = Duration::from_millis(100);
        let hung = sh("sleep 30 & sleep 30", limit);
        assert!(
            matches!(hung, Err(Failed::Timeout(actual)) if actual == limit),
            "{hung:?}"
        );
    }

    #[test]
    fn a_launcher_that_exits_while_its_child_holds_the_pipe_does_not_hang() {
        let start = Instant::now();
        let r = sh("sleep 30 & exit 0", Duration::from_secs(60));
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert!(
            matches!(r, Err(Failed::Incomplete(_))),
            "output still held open is no report"
        );
    }

    #[test]
    fn output_past_the_budget_is_not_a_report() {
        let r = sh("head -c 80000000 /dev/zero", Duration::from_secs(60));
        assert!(matches!(r, Err(Failed::Incomplete(_))));
    }
}
