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
///
/// On the fallback the command must remain in its marked process group in the foreground.
/// A server that daemonizes must be hosted outside fast-gate's tree, for example in a container.
/// A descendant that leaves the marked group can be adopted and stopped by the run's launcher.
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
        systemd_shared(argv)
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

/// The waiting phase ends when either the placed worker or the monotonic watchdog takes
/// the decision directory. A late worker cannot start after the watchdog takes it.
const SHARED_WATCH: &str = r#"
    unit=$1 expected=$2 deadline=$3 entry=$4
    shift 4
    manager=()
    while [[ "$1" != -- ]]; do manager+=("$1"); shift; done
    shift
    gate=$(mktemp -d "${TMPDIR:-/tmp}/fastgate-shared.XXXXXXXXXX") || exit 3
    exec 3<&0
    "${manager[@]}" -- /bin/bash -p -c "$entry" fastgate-placement "$gate" "$expected" "$@" <&3 3<&- &
    scope=$!
    exec 3<&-
    (
        sleep "$deadline" &
        timer=$!
        trap 'kill "$timer" 2>/dev/null; exit' TERM
        wait "$timer" || exit
        if ln -sT expired "$gate/decision" 2>/dev/null; then
            kill -TERM "$scope" 2>/dev/null
            timeout 4s systemctl --user stop --no-block "$unit"
            kill -KILL "$scope" 2>/dev/null
        fi
    ) </dev/null >/dev/null 2>&1 &
    watcher=$!
    trap 'kill -TERM "$scope" 2>/dev/null' TERM INT HUP
    wait "$scope"
    result=$?
    if [[ "$(readlink "$gate/decision")" == expired ]]; then
        wait "$watcher"
        printf '%s\n' 'the shared scope did not start before its deadline' >&2
        result=3
    else
        kill -TERM "$watcher" 2>/dev/null
        wait "$watcher" 2>/dev/null
        if [[ "$(readlink "$gate/decision")" != started ]]; then
            timeout 4s systemctl --user stop --no-block "$unit" </dev/null >/dev/null 2>&1
            result=3
        fi
    fi
    rm -rf -- "$gate"
    exit "$result"
"#;

const SHARED_ENTRY: &str = r#"
    gate=$1 expected=$2
    shift 2
    IFS= read -r cgroup </proc/self/cgroup || exit 3
    [[ "$cgroup" == "0::$expected" ]] || exit 3
    ln -sT started "$gate/decision" 2>/dev/null || exit 3
    exec -- "$@"
"#;

fn systemd_shared(argv: &[OsString]) -> Command {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let unique = NEXT.fetch_add(1, Ordering::Relaxed);
    let unit = format!(
        "fastgate-shared-{}-{}-{unique}.scope",
        std::process::id(),
        crate::model::boot_ms()
    );
    let expected = format!("{}/{SHARED_SLICE}/{unit}", super::manager_root());
    let mut systemd = user_command("systemd-run");
    systemd
        .args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--expand-environment=no",
        ])
        .arg(format!("--slice={SHARED_SLICE}"))
        .arg(format!("--unit={unit}"));
    keep_runtime(&mut systemd);

    shared_wrapper(argv, &systemd, &unit, &expected, "20")
}

fn shared_wrapper(
    argv: &[OsString],
    manager: &Command,
    unit: &str,
    expected: &str,
    deadline: &str,
) -> Command {
    let mut wrapper = Command::new("/bin/bash");
    wrapper
        .args([
            "-p",
            "-c",
            SHARED_WATCH,
            "fastgate-shared",
            unit,
            expected,
            deadline,
            SHARED_ENTRY,
        ])
        .arg(manager.get_program())
        .args(manager.get_args())
        .arg("--")
        .args(argv)
        .envs(
            manager
                .get_envs()
                .filter_map(|(key, val)| Some((key, val?))),
        );
    wrapper
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shared_start_job_has_a_deadline_and_cannot_exec_late() {
        let d = tempfile::tempdir().expect("temp");
        let marker = d.path().join("started");
        use std::os::unix::fs::PermissionsExt;
        let ctl = d.path().join("systemctl");
        std::fs::write(&ctl, "#!/bin/sh\nexit 0\n").expect("systemctl fixture");
        std::fs::set_permissions(&ctl, std::fs::Permissions::from_mode(0o700)).expect("executable");
        let mut pending = Command::new("/bin/bash");
        pending.env("PATH", format!("{}:/usr/bin:/bin", d.path().display()));
        pending.args(["-p", "-c", r#"shift; sleep 1; exec "$@""#, "pending"]);
        let expected = crate::machine::cgroup::own().expect("cgroup");
        let cgroup = expected
            .strip_prefix(crate::machine::CGROUP_ROOT)
            .expect("prefix");
        let expected = format!("/{}", cgroup.display());
        let mut command = shared_wrapper(
            &["touch".into(), marker.clone().into_os_string()],
            &pending,
            "fastgate-test-pending.scope",
            &expected,
            "0.1",
        );
        assert_eq!(command.status().expect("pending start").code(), Some(3));
        assert!(!marker.exists(), "the unplaced payload never executes");
    }

    #[test]
    fn a_placed_shared_command_outlives_its_start_deadline() {
        let mut manager = Command::new("/bin/bash");
        manager.args(["-p", "-c", r#"shift; exec "$@""#, "placed"]);
        let cgroup = crate::machine::cgroup::own().expect("cgroup");
        let cgroup = cgroup
            .strip_prefix(crate::machine::CGROUP_ROOT)
            .expect("prefix");
        let expected = format!("/{}", cgroup.display());
        let mut cmd = shared_wrapper(
            &["sleep".into(), "0.3".into()],
            &manager,
            "fastgate-test-placed.scope",
            &expected,
            "0.2",
        );
        assert!(cmd.status().expect("placed launch").success());
    }
}
