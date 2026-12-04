//! The startup checks share one final exec, after the launcher has recorded the producer.

use super::{SliceClaim, StartFailure, manager_command};
use crate::client::{self, Capture};
use std::process::Command;
use std::time::Instant;

/// Starts the transient slice `name` with swap off, in one D-Bus call, which leaves no drop-in
/// file behind and goes away when the slice stops.
pub(super) fn start_transient(claim: &SliceClaim, deadline: Instant) -> Result<(), StartFailure> {
    let mut cmd = manager_command("busctl");
    let description = claim.description();
    cmd.args([
        "--user",
        &client::busctl_timeout(deadline),
        "call",
        "org.freedesktop.systemd1",
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
        "StartTransientUnit",
        "ssa(sv)a(sa(sv))",
        claim.name(),
        "fail",
        "2",
        "Description",
        "s",
        &description,
        "MemorySwapMax",
        "t",
        "0",
        "0",
    ]);
    start_with(&mut cmd, claim.name(), deadline)
}

pub(super) fn start_with(
    cmd: &mut Command,
    name: &str,
    deadline: Instant,
) -> Result<(), StartFailure> {
    let (status, stderr) = client::run_until(cmd, Capture::Stderr, deadline).map_err(|why| {
        StartFailure::Uncertain(format!(
            "could not read the slice {name} start result: {why}"
        ))
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(StartFailure::Uncertain(format!(
            "`busctl --user` could not start slice {name}: {}",
            String::from_utf8_lossy(&stderr).trim()
        )))
    }
}

/// The guard's checks run before the workload environment is installed.
const CHECK: &str = r#"check_scope() {
  local root=$1 want=$2 cg limit
  cg=$(sed -n 's/^0:://p' /proc/self/cgroup 2>/dev/null)
  case "$cg/" in
    "$want"/*) ;;
    *) echo "fastgate: this child is in cgroup ${cg:-(unreadable)}, not under $want" >&2; return 1 ;;
  esac
  limit=$(cat "$root${want%/*}/memory.swap.max" 2>/dev/null)
  if [ "$limit" != 0 ]; then
    echo "fastgate: the run's slice ${want%/*} reads memory.swap.max ${limit:-(unreadable)}, not 0" >&2
    return 1
  fi
}
check_scope "$2" "$3" || exit 125
set -- "$1" "${@:4}"
"#;

/// The parent opens execution by recording the unguarded group, then writing the acknowledgement.
const WAIT: &str = r#"acknowledge() {
  local reply
  IFS= read -r reply
}
acknowledge || exit 125
"#;

// The final shell owns the descriptor table. Close inherited descriptors above stderr and verify
// the resulting table.
const CLOSE_INHERITED: &str = r#"
close_inherited() {
  local directory=/proc/$BASHPID/fd entry fd
  [[ -r $directory && -x $directory ]] || return 1
  for entry in "$directory"/*; do
    fd=${entry##*/}
    case $fd in
      0|1|2) continue ;;
      *[!0-9]*) return 1 ;;
    esac
    # The shell's glob can see its transient directory descriptor.
    [[ -L $entry ]] || continue
    exec {fd}>&- || return 1
  done
  # Verify the final table without following any of its names outside procfs.
  for entry in "$directory"/*; do
    case ${entry##*/} in
      0|1|2) ;;
      *) [[ ! -L $entry ]] || return 1 ;;
    esac
  done
}
"#;

fn recorded_descriptors(text: &mut String) {
    text.push_str(CLOSE_INHERITED);
    text.push_str("close_inherited || exit 125\n");
    text.push_str("[[ -p /proc/$BASHPID/fd/1 && -p /proc/$BASHPID/fd/2 ]] || exit 125\n");
}

const CTL_FENCE_COPIES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../../scripts/gate/_queue-fd.sh"
));
/// Exact child lock copies named by the native CTL launcher.
pub const CTL_FENCE_COPIES_ENV: &str = "FG_CTL_FENCE_COPIES";

/// Close only the native CTL supervisor's verified fence copies. Unrelated inherited
/// descriptors must reach the scheduler, which can then decline optional recording.
pub fn scheduler_prefix(fences: String) -> [String; 6] {
    [
        "/bin/bash".into(),
        "-p".into(),
        "-c".into(),
        format!(
            "{CTL_FENCE_COPIES}\nfg_queue_close_fence_copies \"$1\" || :\nshift\nexec -- \"$@\"\n"
        ),
        "fastgate-scheduler".into(),
        fences,
    ]
}

/// What the startup shell does before the workload: which variables it carries, and which
/// descriptors the workload starts with.
#[derive(Clone, Copy, Default)]
pub(in crate::process) struct Environment<'a> {
    pub isolated: bool,
    pub removed: &'a [&'a str],
    pub descriptors: Descriptors,
    pub compiler_checker_arg: Option<usize>,
}

#[derive(Clone, Copy, Default)]
pub(in crate::process) enum Descriptors {
    /// Every descriptor fastgate's launcher leaves open across exec reaches the workload.
    #[default]
    Inherit,
    /// The closed launch: `/dev/null` on stdin, pipes on stdout and stderr, nothing else.
    NullInput,
    /// Pipes on all three standard descriptors, and nothing else.
    Pipes,
}

pub(super) fn check_script(names: &[&str], environment: Environment<'_>) -> Result<String, String> {
    exec_script(CHECK, names, environment)
}

pub(super) fn wait_script(names: &[&str], environment: Environment<'_>) -> Result<String, String> {
    exec_script("", names, environment)
}

fn exec_script(
    check: &str,
    names: &[&str],
    environment: Environment<'_>,
) -> Result<String, String> {
    let mut text = check.to_owned();
    if let Some(index) = environment.compiler_checker_arg {
        text.push_str(&format!(
            r#"
IFS= read -r compiler_gate || exit 125
case "$compiler_gate" in
  'start 1'|'start 2'|'start 3'|'start 4') compiler_width=${{compiler_gate#start }} ;;
  *) exit 125 ;;
esac
compiler_argv=("${{@:2}}")
[[ "${{compiler_argv[{index}-1]}}" == --checkers ]] || exit 125
compiler_argv[{index}]=$compiler_width
"#
        ));
    } else {
        text.push_str(WAIT);
    }
    for i in 0..names.len() {
        text.push_str(&format!("export -n FASTGATE_GUARD_V_{i} || exit 125\n"));
    }
    text.push_str(
        r#"check_name() {
  local attrs
  if attrs=$(declare -p "$1" 2>/dev/null); then
    attrs=${attrs#declare -}; attrs=${attrs%% *}
    case "$attrs" in *[raA]*) echo "fastgate: cannot export target variable $1" >&2; return 1;; esac
  fi
}
shopt -s execfail || exit 125
"#,
    );
    for name in names {
        if !valid_name(name) {
            return Err("the child environment has an invalid variable name".into());
        }
        text.push_str(&format!("check_name {name} || exit 125\n"));
    }
    if environment.isolated {
        // A command substitution, because the shell waits for its child before the next
        // command. A process substitution's child is reaped only when its exit is signalled, so
        // it can outlive the exec and still be the workload's. A detached strace's start-up
        // takes any child's exit for its attach helper's and execs the target untraced, where
        // its seccomp filter fails the exec with ENOSYS. Bash always exports SHLVL, so an empty
        // or failed listing means isolation could not run. `compgen -e` lists only identifiers,
        // which hold no blank or glob character, so the unquoted expansion yields each exactly.
        text.push_str("names=$(compgen -e) || exit 125\n");
        text.push_str("for name in $names; do export -n \"$name\"; done\n");
    }
    // The scope launcher can set a new invocation ID after fastgate cleaned its own environment.
    // Remove it here. An explicit workload value is installed from its carrier below.
    text.push_str("unset -v INVOCATION_ID || exit 125\n");
    for name in environment.removed {
        if !valid_name(name) {
            return Err("the child environment has an unsupported removal".into());
        }
        text.push_str(&format!("unset -v {name} || exit 125\n"));
    }
    match environment.descriptors {
        Descriptors::Inherit => {}
        Descriptors::NullInput => {
            text.push_str("exec </dev/null || exit 125\n");
            recorded_descriptors(&mut text);
            text.push_str("[[ /proc/$BASHPID/fd/0 -ef /dev/null ]] || exit 125\n");
        }
        Descriptors::Pipes => {
            recorded_descriptors(&mut text);
            text.push_str("[[ -p /proc/$BASHPID/fd/0 ]] || exit 125\n");
        }
    }
    text.push_str("printf ready > \"$1\" || exit 125\n");
    for (i, name) in names.iter().enumerate() {
        if name != &"GOMAXPROCS" || environment.compiler_checker_arg.is_none() {
            text.push_str(&format!("{name}=${{FASTGATE_GUARD_V_{i}}} "));
        }
    }
    if environment.compiler_checker_arg.is_some() {
        text.push_str("GOMAXPROCS=$compiler_width exec -- \"${compiler_argv[@]}\"\n");
    } else {
        text.push_str("exec -- \"${@:2}\"\n");
    }
    text.push_str(
        r#"# Only a failed exec returns. Truncating the existing marker needs no new space.
: >| "$1" || kill -KILL "$$"
exit 125
"#,
    );
    Ok(text)
}

pub fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|c| c == b'_' || c.is_ascii_alphabetic())
        && bytes.all(|c| c == b'_' || c.is_ascii_alphanumeric())
}

/// The startup wrapper and the inner guard shell both carry the marker in argv. At the cap,
/// inspect the still-owned process before signalling it. A preflight marker alone cannot show
/// that the workload began.
pub fn workload_observed(pid: u32, marker: &std::path::Path) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|bytes| {
        !bytes.is_empty()
            && !bytes
                .split(|b| *b == 0)
                .any(|arg| arg == marker.as_os_str().as_encoded_bytes())
    })
}

#[cfg(test)]
mod joins;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    #[test]
    fn a_recorded_start_closes_an_inherited_pipe_and_replaces_stdin() {
        let folder = tempfile::tempdir().expect("temp");
        let marker = folder.path().join("start");
        let script = wait_script(
            &[],
            Environment {
                descriptors: Descriptors::NullInput,
                ..Environment::default()
            },
        )
        .expect("recorded startup script");
        let mut child = Command::new("/bin/bash")
            .args([
                "-p",
                "-c",
                r#"exec 9< <(printf outside); exec /bin/bash -p -c "$@""#,
                "fixture",
                &script,
                "recorded-start",
            ])
            .arg(&marker)
            .args([
                "/bin/bash",
                "-p",
                "-c",
                r#"[[ ! -L /proc/$BASHPID/fd/9 && /proc/$BASHPID/fd/0 -ef /dev/null ]] || exit 1
printf out
printf err >&2"#,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start guard");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"start\n")
            .expect("acknowledge the guard");
        let out = child.wait_with_output().expect("reap guard");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"out");
        assert_eq!(out.stderr, b"err");
        assert_eq!(std::fs::read(marker).expect("guard marker"), b"ready");
    }

    #[test]
    fn the_recorded_prefix_that_issues_a_token_closes_an_inherited_pipe() {
        let folder = tempfile::tempdir().expect("temp");
        let marker = folder.path().join("start");
        let closed = super::super::start_recorded_prefix(None, &marker, &[], false)
            .expect("recorded startup prefix");
        let super::super::ClosedPrefix { argv, launch: _ } = closed;
        let mut child = Command::new("/bin/bash")
            .args([
                "-p",
                "-c",
                r#"exec 9< <(printf outside); exec "$@""#,
                "fixture",
            ])
            .args(&argv)
            .args([
                "/bin/bash",
                "-p",
                "-c",
                r#"[[ ! -L /proc/$BASHPID/fd/9 && /proc/$BASHPID/fd/0 -ef /dev/null ]] || exit 1
[[ -p /proc/$BASHPID/fd/1 && -p /proc/$BASHPID/fd/2 ]] || exit 2
printf closed"#,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the recorded prefix");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"start\n")
            .expect("acknowledge the startup shell");
        let out = child.wait_with_output().expect("reap the startup shell");
        assert!(out.status.success(), "{out:?}");
        assert_eq!(out.stdout, b"closed");
        assert_eq!(std::fs::read(marker).expect("startup marker"), b"ready");
    }

    #[test]
    fn a_ready_marker_does_not_prove_the_workload_has_started() {
        let folder = tempfile::tempdir().expect("temp");
        let marker = folder.path().join("start");
        let mut control = Command::new("sh")
            .args([
                "-c",
                "printf ready > \"$1\"; echo ready; exec sleep 60",
                "fixture",
            ])
            .arg(&marker)
            .stdout(Stdio::piped())
            .spawn()
            .expect("control process");
        let mut reader = BufReader::new(control.stdout.take().expect("signal pipe"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("ready output");
        // The exec preserves stdout, so wait for the kernel to show its argv.
        let after = super::super::wait(std::time::Duration::from_secs(1), || {
            workload_observed(control.id(), &marker)
        });
        control.kill().expect("stop workload");
        control.wait().expect("reap workload");
        assert!(after, "the actual exec changes the kernel's argv");

        let mut before = Command::new("sh")
            .args([
                "-c",
                "printf ready > \"$1\"; echo ready; read hold",
                "fixture",
            ])
            .arg(&marker)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("control process");
        let mut reader = BufReader::new(before.stdout.take().expect("signal pipe"));
        line.clear();
        reader.read_line(&mut line).expect("ready output");
        let observed = workload_observed(before.id(), &marker);
        before.kill().expect("stop control process");
        before.wait().expect("reap control process");
        assert!(!observed, "preflight is not proof of exec");
    }
}
