//! The independent process group or scope of a service explicitly started outside a run.
use super::{available, keep_runtime, user_command};
use std::ffi::OsString;
use std::process::Command;

/// The slice fast-gate starts shared servers and build daemons in: outside every run's slice, so
/// stopping a run never ends a server other runs use, and a server never keeps a run's lease.
pub const SHARED_SLICE: &str = "fastgate_shared.slice";

/// `argv` as a command that runs in a scope of [`SHARED_SLICE`], for a program meant to outlive the
/// run that starts it. Without systemd it runs in a process group of its own. It gets no lease
/// descriptor either way, because lease descriptors are closed to new programs.
pub fn shared(argv: &[OsString]) -> Command {
    if !argv.is_empty() {
        match crate::machine::group::shared_markers() {
            Ok(Some(markers)) => return shared_fallback(argv, &markers),
            Ok(None) => {}
            Err(why) => {
                let mut refused = Command::new("/bin/sh");
                refused.args([
                    "-c",
                    r#"printf '%s\n' "$1" >&2; exit 3"#,
                    "fastgate-shared",
                    &why,
                ]);
                return refused;
            }
        }
    }
    if available() {
        let mut cmd = user_command("systemd-run");
        cmd.args(["--user", "--scope", "--quiet", "--collect"])
            .arg(format!("--slice={SHARED_SLICE}"));
        cmd.arg("--expand-environment=no");
        keep_runtime(&mut cmd);
        cmd.arg("--").args(argv);
        cmd
    } else {
        // An empty `argv` names no program, so spawning it fails instead of running something. A
        // group of its own keeps it out of the run's group, which keeps the run's lease and which
        // a cancel ends.
        let mut cmd = Command::new(argv.first().cloned().unwrap_or_default());
        cmd.args(argv.get(1..).unwrap_or_default());
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        cmd
    }
}

/// Set a persistent PID/start-time marker in the new group before the shared command execs.
/// Keeping the same PID preserves the caller's Child handle and signalling semantics.
fn shared_fallback(argv: &[OsString], markers: &std::ffi::OsStr) -> Command {
    use std::os::unix::process::CommandExt;
    const MARK_AND_EXEC: &str = r#"
        mark() {
            IFS= read -r stat < "/proc/$$/stat" || return 1
            fields=${stat##*) }
            set -f
            set -- $fields
            shift 19 || return 1
            umask 077
            printf '%s
' "$1" > "$marks/$$.share"
        }
        marks=$1
        shift
        mark || exit 3
        unset _FASTGATE_SHARED_MARKERS
        exec "$@"
    "#;
    let marker = crate::machine::group::SHARED_ARGV0;
    let mut command = Command::new("/bin/sh");
    command
        .arg0(marker)
        .args(["-c", MARK_AND_EXEC, marker])
        .arg(markers)
        .args(argv);
    command.process_group(0);
    command
}
