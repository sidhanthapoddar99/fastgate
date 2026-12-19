//! The startup checks share one final exec, after the launcher has recorded the producer.

use super::{SliceClaim, StartFailure, manager_command};
use crate::isolation::systemd::client::{self, Capture};
use std::process::Command;
use std::time::Instant;

/// Starts the transient slice `name` with swap off, in one D-Bus call, which leaves no drop-in
/// file behind and goes away when the slice stops.
pub(super) fn start_transient(
    claim: &SliceClaim,
    bind_scope: Option<&str>,
    deadline: Instant,
) -> Result<(), StartFailure> {
    let mut cmd = transient_command(claim, bind_scope, deadline);
    start_with(&mut cmd, claim.name(), deadline)
}

/// The `busctl` call that starts the run's slice for `claim`, swap off.
pub(super) fn transient_command(
    claim: &SliceClaim,
    bind_scope: Option<&str>,
    deadline: Instant,
) -> Command {
    let mut cmd = manager_command("busctl");
    let description = claim.description();
    let properties = [
        ["Description", "s", &description],
        ["MemorySwapMax", "t", "0"],
        // A slice asks for I/O accounting itself, so the manager keeps the `io` controller on
        // for it until the slice stops. Otherwise it turns `io` off when the last scope that
        // asked for it ends, which deletes the slice's `io.stat` before its writes are read
        // and makes a new one, with a new counter, when the next scope starts. A manager that
        // does not delegate `io` accepts the setting and counts nothing.
        ["IOAccounting", "b", "true"],
    ];
    if let Some(scope) = bind_scope {
        let scopes = [scope];
        crate::isolation::systemd::cgroup::transient::call_with_lists(
            &mut cmd,
            deadline,
            claim.name(),
            &properties,
            &[("BindsTo", &scopes), ("After", &scopes)],
        );
    } else {
        crate::isolation::systemd::cgroup::transient::call(
            &mut cmd,
            deadline,
            claim.name(),
            &properties,
        );
    }
    cmd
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

/// The guard's checks run before the workload environment is installed. Bash reads both files
/// itself. `mapfile -t` keeps a final unterminated row and strips only the newline of each row.
const CHECK: &str = r#"check_scope() {
  local root=$1 want=$2 cg= line= limit= IFS=$'\n'
  local -a rows=()
  mapfile -t rows 2>/dev/null < /proc/self/cgroup || rows=()
  for line in "${rows[@]}"; do
    [[ $line == 0::* ]] || continue
    if [[ -n $cg || $line == 0:: ]]; then cg=; break; fi
    cg=${line#0::}
  done
  if [[ -z $want || -z $cg || $cg/ != "$want"/* ]]; then
    echo "fastgate: this child is in cgroup ${cg:-(unreadable)}, not under $want" >&2
    return 1
  fi
  mapfile -t rows 2>/dev/null < "$root${want%/*}/memory.swap.max" || rows=()
  limit="${rows[*]}"
  if [[ ${#rows[@]} != 1 || $limit != 0 ]]; then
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

/// What the startup shell does before the workload: which variables it carries. Every
/// descriptor fastgate's launcher leaves open across exec reaches the workload.
#[derive(Clone, Copy, Default)]
pub(crate) struct Environment<'a> {
    pub isolated: bool,
    pub removed: &'a [&'a str],
}

pub(super) fn check_script(names: &[&str], environment: Environment<'_>) -> Result<String, String> {
    exec_script(CHECK, names, environment)
}

pub(super) fn wait_script(names: &[&str], environment: Environment<'_>) -> Result<String, String> {
    exec_script("", names, environment)
}

/// Clears `command`'s environment for an isolated start so foreign names (including names that are
/// not shell identifiers) never reach the startup shell. When starting inside a slice, keeps only
/// the minimal host names `systemd-run` and `check_scope` need; the shell unexports them before
/// `exec`.
pub(crate) fn clear_isolated_command(command: &mut Command, in_slice: bool) {
    command.env_clear();
    if in_slice {
        if let Some(path) = std::env::var_os("PATH").or_else(fastgate_base::env::default_path) {
            command.env("PATH", path);
        }
        for name in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
    }
}

fn exec_script(
    check: &str,
    names: &[&str],
    environment: Environment<'_>,
) -> Result<String, String> {
    let mut text = check.to_owned();
    text.push_str(WAIT);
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
        text.push_str("names=$(compgen -e || true)\n");
        text.push_str("for name in $names; do export -n \"$name\"; done\n");
    }
    // The scope launcher can set a new invocation ID and bash can set PWD or OLDPWD. Remove them
    // here; any explicit workload value is installed from its carrier below.
    text.push_str("unset -v INVOCATION_ID PWD OLDPWD || exit 125\n");
    if !names.contains(&"SHLVL") {
        // Bash decrements and re-exports `SHLVL` right before `exec`, even when unset, unless it
        // is an array variable (which bash never exports). Suppress it for every start that does
        // not carry `SHLVL` explicitly so fastgate workers inherit a clean environment.
        text.push_str("unset -v SHLVL && declare -a SHLVL || exit 125\n");
    }
    for name in environment.removed {
        if !valid_name(name) {
            return Err("the child environment has an unsupported removal".into());
        }
        text.push_str(&format!("unset -v {name} || exit 125\n"));
    }
    text.push_str("printf ready > \"$1\" || exit 125\n");
    for (i, name) in names.iter().enumerate() {
        text.push_str(&format!("{name}=${{FASTGATE_GUARD_V_{i}}} "));
    }
    text.push_str("exec -- \"${@:2}\"\n");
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
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    #[test]
    fn the_scope_guard_requires_one_matching_cgroup_and_one_zero_swap_limit() {
        crate::isolation::group::tree::with_parallel_children(check_scope_files)
            .expect("hold child ownership through the guard checks");
    }

    fn check_scope_files() {
        let check = CHECK.replace("/proc/self/cgroup", r#""$root/cgroup""#);
        // The guard has no external tools, and none of its scratch names reach the workload.
        let script = format!("PATH=\n{check}[[ ! -v line && ! -v rows && ! -v cg && ! -v limit ]]");
        let group = "0::/target/child\n";
        for (cgroup, swap, want, exit) in [
            (Some(group), Some("0\n"), "/target", 0),
            (Some("1:cpu:/x\n0::/target"), Some("0"), "/target", 0),
            (Some(group), Some("max\n"), "/target", 125),
            (Some(group), Some("0\nmax\n"), "/target", 125),
            (Some(group), Some("0\n1"), "/target", 125),
            (Some(group), Some("0 \n"), "/target", 125),
            (Some(group), Some(""), "/target", 125),
            (Some(group), None, "/target", 125),
            (None, Some("0"), "/target", 125),
            (Some("0::/target2"), Some("0"), "/target", 125),
            (Some("0::/target\n0::/target"), Some("0"), "/target", 125),
            (Some("0::\n0::/target"), Some("0"), "/target", 125),
            (Some(group), Some("0"), "", 125),
        ] {
            let out = run_guard(&script, cgroup, swap, want);
            assert_eq!(
                out.status.code(),
                Some(exit),
                "{cgroup:?} {swap:?} {want:?}: {out:?}"
            );
        }
    }

    fn run_guard(
        script: &str,
        cgroup: Option<&str>,
        swap: Option<&str>,
        want: &str,
    ) -> std::process::Output {
        let dir = tempfile::tempdir().expect("fixture");
        for (name, text) in [("cgroup", cgroup), ("memory.swap.max", swap)] {
            if let Some(text) = text {
                std::fs::write(dir.path().join(name), text).expect("fixture file");
            }
        }
        Command::new("bash")
            .env_clear()
            .args(["-p", "-c", script, "guard", "marker"])
            .arg(dir.path())
            .arg(want)
            .output()
            .expect("guard shell")
    }

    #[test]
    fn a_ready_marker_does_not_prove_the_workload_has_started() {
        // The fallback capture sweeps the process's descendants under the exclusive lease.
        crate::isolation::group::tree::with_parallel_children(check_workload_observation)
            .expect("hold child ownership until both fixture children are reaped");
    }

    fn check_workload_observation() {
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
        let after = crate::isolation::poll::wait(std::time::Duration::from_secs(1), || {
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
