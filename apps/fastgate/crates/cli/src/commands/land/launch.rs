use fastgate_process::client::{self, Capture};
use fastgate_process::process::guard::GUARD_ENV;
use std::ffi::OsString;
use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

pub(super) const WORKER: &str = "__land-worker";
pub(super) const POSTSUBMIT: &str = "__land-postsubmit-worker";
const POSTSUBMIT_START_ERROR: &str = "FG_LANDING_POSTSUBMIT_START_ERROR";
const POSTSUBMIT_RETRY_SCOPE: &str = "FG_LANDING_POSTSUBMIT_RETRY_SCOPE";
const POSTSUBMIT_SLICE: &str = "fastgatepostsubmit.slice";
const DETACH: &str = "import subprocess, sys\nsubprocess.Popen(sys.argv[1:], close_fds=True, start_new_session=True)";
// The scoped helper exits after spawning a worker that waits for the caller's permit. If the
// scope start times out, even a late helper can only observe EOF and never start the worker.
const DETACH_SCOPED: &str = r#"import pathlib, subprocess, sys
paths = pathlib.Path('/proc/self/cgroup').read_text().splitlines()
if not any(path.startswith('0::') and path.split('/')[-2:-1] == [sys.argv[1]] for path in paths):
    sys.exit('postsubmit worker is outside its own systemd slice')
subprocess.Popen(
    [sys.executable, '-I', '-c', sys.argv[2], *sys.argv[3:]],
    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, close_fds=True, start_new_session=True,
)
"#;
const WAIT_FOR_SCOPE: &str = r#"import os, sys
if sys.stdin.buffer.read(1) == b'1':
    with open(os.devnull, 'rb') as null:
        os.dup2(null.fileno(), 0)
    os.execv(sys.argv[1], sys.argv[1:])
"#;
const ENV: &[&str] = &[
    "HOME",
    "PATH",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "MISE_DATA_DIR",
    "USER",
    "LOGNAME",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "FASTGATE_PARITY_STUDIO",
    super::WINDOW,
];
const FIXTURE_ENV: &[&str] = &[
    fastgate_queue::PRIVATE_QUEUE_ENV,
    fastgate_queue::FIXED_QUEUE_CAPACITY_ENV,
    GUARD_ENV,
    "FG_TEST_COLD_MEMORY_MIB",
    "FG_TEST_RUNTIME",
    "FG_TEST_VIEW_RUNTIME",
];

pub(super) enum ScopeIssue {
    Unavailable(String),
    Retry(String),
}

pub(super) fn scope_issue() -> Option<ScopeIssue> {
    let reason = std::env::var(POSTSUBMIT_START_ERROR).ok()?;
    Some(if std::env::var_os(POSTSUBMIT_RETRY_SCOPE).is_some() {
        ScopeIssue::Retry(reason)
    } else {
        ScopeIssue::Unavailable(reason)
    })
}

pub(super) fn start(home: &Path, worker: &str) -> io::Result<()> {
    start_with(home, &std::env::current_exe()?, worker)
}

fn start_with(home: &Path, binary: &Path, worker: &str) -> io::Result<()> {
    if worker != POSTSUBMIT {
        return detach(home, binary, worker, None);
    }
    let manager = fastgate_queue::scope::state();
    if matches!(manager, Ok(false))
        && fastgate_queue::Store::uses_private_fixture()
        && std::env::var_os(GUARD_ENV).is_some_and(|value| value == "off")
    {
        return detach(home, binary, worker, None);
    }
    match start_scope(home, binary, manager) {
        Ok(()) => Ok(()),
        Err(issue) => detach(home, binary, worker, Some(&issue)),
    }
}

pub(super) fn retry_scope(home: &Path) -> Result<(), ScopeIssue> {
    let binary = std::env::current_exe().map_err(|why| ScopeIssue::Retry(why.to_string()))?;
    start_scope(home, &binary, fastgate_queue::scope::state())
}

fn start_scope(
    home: &Path,
    binary: &Path,
    manager: Result<bool, String>,
) -> Result<(), ScopeIssue> {
    match manager {
        Ok(true) => detach_scoped(home, binary).map_err(|why| ScopeIssue::Retry(why.to_string())),
        Ok(false) => Err(ScopeIssue::Unavailable(
            "postsubmit requires a user systemd service with transient scopes".to_owned(),
        )),
        Err(why) => Err(ScopeIssue::Retry(format!(
            "could not check user systemd: {why}"
        ))),
    }
}

fn detach(home: &Path, binary: &Path, worker: &str, issue: Option<&ScopeIssue>) -> io::Result<()> {
    let mut cmd = command("/usr/bin/python3", home);
    cmd.args(["-I", "-c", DETACH]).arg(binary).arg(worker);
    match issue {
        Some(ScopeIssue::Unavailable(reason)) => {
            cmd.env(POSTSUBMIT_START_ERROR, reason);
        }
        Some(ScopeIssue::Retry(reason)) => {
            cmd.env(POSTSUBMIT_START_ERROR, reason)
                .env(POSTSUBMIT_RETRY_SCOPE, "1");
        }
        None => {}
    }
    if cmd.status()?.success() {
        Ok(())
    } else {
        Err(io::Error::other("could not launch the landing worker"))
    }
}

fn detach_scoped(home: &Path, binary: &Path) -> io::Result<()> {
    let (mut permit, waiting) = UnixStream::pair()?;
    let mut cmd = scope_command(home, binary);
    cmd.stdin(Stdio::from(OwnedFd::from(waiting)));
    let (status, output) = client::run(&mut cmd, Capture::Stderr, Duration::from_secs(10))
        .map_err(|why| {
            io::Error::other(format!("could not start the postsubmit user scope: {why}"))
        })?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "the postsubmit user scope exited with {status}: {}",
            String::from_utf8_lossy(&output).trim()
        )));
    }
    permit.write_all(b"1")
}

fn scope_command(home: &Path, binary: &Path) -> Command {
    let mut cmd = command("systemd-run", home);
    let manager = fastgate_queue::scope::manager_dir();
    cmd.env("XDG_RUNTIME_DIR", &manager)
        .args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--no-ask-password",
            "--expand-environment=no",
        ])
        .arg(format!("--slice={POSTSUBMIT_SLICE}"));
    let runtime = fastgate_queue::scope::payload_runtime();
    if Path::new(&runtime) != manager {
        let mut arg = OsString::from("--setenv=XDG_RUNTIME_DIR=");
        arg.push(runtime);
        cmd.arg(arg);
    }
    cmd.args([
        "--",
        "/usr/bin/python3",
        "-I",
        "-c",
        DETACH_SCOPED,
        POSTSUBMIT_SLICE,
        WAIT_FOR_SCOPE,
    ])
    .arg(binary)
    .arg(POSTSUBMIT);
    cmd
}

fn command(program: &str, home: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .envs(environment())
        .env(fastgate_home::HOME_ENV, home)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

pub(super) fn environment() -> impl Iterator<Item = (&'static str, OsString)> {
    let fixture = std::env::var_os(fastgate_queue::PRIVATE_QUEUE_ENV).is_some();
    ENV.iter()
        .copied()
        .chain(FIXTURE_ENV.iter().copied().filter(move |_| fixture))
        .filter_map(|name| std::env::var_os(name).map(|value| (name, value)))
        .chain([
            ("LC_ALL", "C.UTF-8".into()),
            ("NO_COLOR", "1".into()),
            ("GIT_TERMINAL_PROMPT", "0".into()),
        ])
}

#[cfg(test)]
mod tests;
