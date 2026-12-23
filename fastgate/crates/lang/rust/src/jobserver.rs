//! How Cargo gets the tokens of a build whose jobs can change: a jobserver on a named pipe.
//!
//! Cargo and its compilers take a jobserver's pipe only as a descriptor that is already open. Older
//! versions of make refuse to start when they are told a path. So a shell opens the pipe and becomes
//! Cargo. It starts after the target's own `wrap`, which may close descriptors, change variables or
//! not see the pipe at all, and it names the pipe only when it has it open: a compiler warns of a
//! jobserver that it cannot reach. Whatever goes wrong with it, Cargo starts with the job count that
//! its variables name.

use std::path::Path;

/// `$0` is the pipe, `$1` the jobs that the build starts with, and the rest is the command. A job
/// count, a jobserver or a descriptor of that number that the `wrap` brought stays, and the build
/// then keeps its jobs. Cargo reads its own variable before make's, and gives it to its compilers
/// and build scripts alone.
///
/// `command` keeps a failed `exec` from ending the shell. A shell sets the last three variables for
/// what it starts, so the command gets them as the shell itself was given them. The shell's own names
/// are odd, because one that the command has too would change there.
const OPEN: &str = r#"_fg_start=$1
shift
case "$CARGO_MAKEFLAGS $MAKEFLAGS $MFLAGS" in
  *--jobserver*) ;;
  *) if [ "$CARGO_BUILD_JOBS" = "$_fg_start" ] && [ -p "$0" ] &&
    ! { command true >&8; } 2>/dev/null && { command exec 8<>"$0"; } 2>/dev/null; then
    export CARGO_MAKEFLAGS='-j --jobserver-fds=8,8 --jobserver-auth=8,8'
  fi ;;
esac
_fg_line='
'
_fg_given=$_fg_line$({ tr '\0' '\n' </proc/$$/environ; } 2>/dev/null)$_fg_line
for _fg_name in PWD OLDPWD SHLVL; do
  case $_fg_given in *"$_fg_line$_fg_name="*)
    _fg_own=${_fg_given#*"$_fg_line$_fg_name="}
    set -- "$_fg_name=${_fg_own%%"$_fg_line"*}" "$@" ;;
  esac
done
exec /usr/bin/env -u PWD -u OLDPWD -u SHLVL "$@""#;

/// The words before a Cargo call that starts with `start` jobs, which give it the tokens in `pipe`.
pub(crate) fn opening(pipe: &Path, start: u32) -> Vec<String> {
    let pipe = pipe.to_string_lossy().into_owned();
    let words = ["/bin/sh", "-c", OPEN, &pipe, &start.to_string()];
    words.map(str::to_owned).to_vec()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt as _;
    use std::process::Command;

    /// Shows what a command is given: its variables, and what it has as descriptor 8.
    const SHOW: [&str; 3] = [
        "/bin/sh",
        "-c",
        "tr '\\0' '\\n' </proc/$$/environ; echo \"8: $(readlink /proc/$$/fd/8)\"",
    ];

    /// The shells that `/bin/sh` can be, each as it is when it has that name.
    fn shells() -> Vec<&'static str> {
        let known = ["/bin/sh", "/usr/bin/dash", "/bin/bash", "/usr/bin/busybox"];
        let there = known.into_iter().filter(|shell| Path::new(shell).exists());
        let there: Vec<_> = there.collect();
        assert!(there.contains(&"/bin/sh"));
        there
    }

    /// What a command is given behind the words for `pipe` and a start with 2 jobs, when `shell` is
    /// `/bin/sh`, and what it is given without them. `before` runs first, as a target's `wrap` does,
    /// in bash.
    fn given(shell: &str, pipe: &Path, before: &str) -> [Vec<String>; 2] {
        let words = opening(pipe, 2);
        assert_eq!(words[0], "/bin/sh");
        let shell = match shell {
            "/usr/bin/busybox" => vec![shell.to_owned(), "sh".into()],
            _ => vec![shell.to_owned()],
        };
        let opened = shell.into_iter().chain(words[1..].iter().cloned());
        [opened.collect(), Vec::new()].map(|opened: Vec<String>| {
            let mut command = Command::new("/bin/bash");
            command
                .args(["-c", &format!("{before}\nexec \"$@\""), "wrap"])
                .args(opened)
                .args(SHOW)
                .env_clear()
                .env("CARGO_BUILD_JOBS", "2")
                .env("PATH", "/usr/bin:/bin")
                .arg0("sh");
            let ran = command.output().expect("a shell");
            assert!(ran.status.success(), "{ran:?}");
            assert_eq!(String::from_utf8_lossy(&ran.stderr), "", "{before}");
            let text = String::from_utf8(ran.stdout).expect("text");
            let mut lines: Vec<_> = text.lines().map(str::to_owned).collect();
            lines.sort_unstable();
            lines
        })
    }

    fn pipe(dir: &tempfile::TempDir) -> std::path::PathBuf {
        let pipe = dir.path().join("it's a $pipe");
        let made = Command::new("mkfifo").arg(&pipe).status();
        assert!(made.expect("mkfifo").success());
        pipe
    }

    /// Cargo is told of the pipe when it has it open, and everything else is as without the shell,
    /// also what a `wrap` changed.
    #[test]
    fn a_command_gets_the_pipe_and_else_what_it_gets_without_the_shell() {
        let dir = tempfile::tempdir().expect("a folder");
        let pipe = pipe(&dir);
        for shell in shells() {
            for before in [
                "unset PWD OLDPWD SHLVL",
                "cd /usr; cd /",
                "export PWD=/none OLDPWD='/no ne' SHLVL=7",
                "export start=1 line=2 name=3 own=4 given='a\nPATH=b'",
            ] {
                let [opened, plain] = given(shell, &pipe, before);
                let (own, rest): (Vec<_>, Vec<_>) = opened
                    .into_iter()
                    .partition(|line| line.starts_with("8: ") || line.contains("--jobserver"));
                let holds = format!("8: {}", pipe.display());
                assert_eq!(own.len(), 2, "{shell} {before}: {own:?}");
                assert_eq!(own[0], holds, "{shell} {before}");
                assert!(own[1].starts_with("CARGO_MAKEFLAGS="), "{own:?}");
                assert!(own[1].ends_with("--jobserver-auth=8,8"), "{own:?}");
                let plain: Vec<_> = plain.into_iter().filter(|line| line != "8: ").collect();
                assert_eq!(rest, plain, "{shell} {before}");
            }
        }
    }

    /// A pipe that cannot be opened, or a `wrap` that brings a job count, a jobserver or a descriptor
    /// of its own, leaves the command what it would get without the shell.
    #[test]
    fn a_command_that_gets_no_pipe_starts_as_without_the_shell() {
        let dir = tempfile::tempdir().expect("a folder");
        let pipe = pipe(&dir);
        let closed = dir.path().join("closed");
        let made = Command::new("mkfifo")
            .args(["-m", "000"])
            .arg(&closed)
            .status();
        assert!(made.expect("mkfifo").success());
        let none = dir.path().join("none");
        // Nothing is closed to root.
        let closed = match rustix::process::geteuid().is_root() {
            true => &none,
            false => &closed,
        };
        for shell in shells() {
            for (pipe, before) in [
                (&none, ""),
                (closed, ""),
                (&pipe, "export CARGO_BUILD_JOBS=5"),
                (&pipe, "unset CARGO_BUILD_JOBS"),
                (&pipe, "export CARGO_MAKEFLAGS='-j --jobserver-auth=3,4'"),
                (&pipe, "export MAKEFLAGS='-j --jobserver-auth=fifo:/x'"),
                (&pipe, "exec 8</dev/null"),
                (&pipe, "exec 8>/dev/null"),
            ] {
                let [opened, plain] = given(shell, pipe, before);
                assert_eq!(opened, plain, "{shell} {before}");
            }
        }
    }
}
