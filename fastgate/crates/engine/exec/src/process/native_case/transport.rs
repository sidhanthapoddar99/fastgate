//! Only the current launch can supply a native case's environment.
use super::{HELPER, Request};
use fastgate_base::env::NATIVE_CASE_ENV_PREFIX;
use std::{
    io,
    path::Path,
    process::{Command, Stdio},
};

pub(super) fn clean_supervisor() -> io::Result<Command> {
    let mut cmd = Command::new(fastgate_base::own_program::startable()?);
    for (key, _) in std::env::vars_os() {
        if key
            .as_encoded_bytes()
            .starts_with(NATIVE_CASE_ENV_PREFIX.as_bytes())
        {
            cmd.env_remove(key);
        }
    }
    Ok(cmd)
}

pub(super) fn supervisor_command(request: &Request<'_>, report: &Path) -> io::Result<Command> {
    let mut supervisor = clean_supervisor()?;
    supervisor
        .current_dir(request.cwd)
        .arg(HELPER)
        .arg(report)
        .arg(request.cap.as_nanos().to_string())
        .arg(request.grace.as_nanos().to_string())
        .arg(if request.isolated { "1" } else { "0" })
        .args(request.argv);
    for name in request.removed {
        supervisor.env_remove(name);
    }
    supervisor
        .envs(
            request
                .environment
                .iter()
                .map(|(key, value)| (format!("{NATIVE_CASE_ENV_PREFIX}{key}"), value)),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(supervisor)
}

pub(super) fn receive(command: &mut Command, isolated: bool) {
    if isolated {
        command.env_clear();
    }
    for (key, value) in std::env::vars_os() {
        if let Some(name) = key
            .to_str()
            .and_then(|k| k.strip_prefix(NATIVE_CASE_ENV_PREFIX))
        {
            command.env_remove(&key).env(name, value);
        }
    }
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn stop_supervisor(
    child: &mut std::process::Child,
    wait: std::time::Duration,
    report: &Path,
    blocked: impl FnOnce(),
) -> io::Result<()> {
    let result = wait_for_supervisor(child, wait).and_then(|status| {
        if !status.success() || super::report::read(report)?.survivors {
            return Err(io::Error::other(
                "the stopped case supervisor did not prove retirement",
            ));
        }
        Ok(())
    });
    result.inspect_err(|_| blocked())
}

#[cfg(any(target_os = "macos", test))]
fn wait_for_supervisor(
    child: &mut std::process::Child,
    wait: std::time::Duration,
) -> io::Result<std::process::ExitStatus> {
    use nix::{
        errno::Errno,
        sys::signal::{self, Signal},
        unistd::Pid,
    };
    use std::time::{Duration, Instant};
    const TICK: Duration = Duration::from_millis(2);
    let pid = Pid::from_raw(child.id() as i32);
    match signal::kill(pid, Signal::SIGTERM) {
        Ok(()) | Err(Errno::ESRCH) => {}
        Err(error) => return Err(error.into()),
    }
    let limit = Instant::now() + wait;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= limit {
            return Err(io::Error::other("the case supervisor did not retire"));
        }
        std::thread::sleep(TICK);
    }
}

#[test]
fn a_held_native_supervisor_cannot_prove_retirement_on_stop() {
    use std::io::Read;
    let mut child = Command::new("sh")
        .args(["-c", "trap '' TERM; printf x; read line"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
    let mut blocked = false;
    let result = stop_supervisor(
        &mut child,
        std::time::Duration::ZERO,
        Path::new("unused"),
        || blocked = true,
    );
    drop(child.stdin.take());
    let _ = child.wait().unwrap();
    assert!(result.is_err() && blocked);
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn timed_out(
    ended: io::Result<bool>,
    requested: bool,
    survivors: bool,
) -> io::Result<bool> {
    match ended {
        // The parent still reports a stopped case. Give it the proof
        // that the supervisor retired the group before acknowledging.
        Err(e) if requested && !survivors && e.kind() == io::ErrorKind::Interrupted => Ok(false),
        result => result,
    }
}

#[test]
fn a_requested_stop_reports_verified_retirement_to_the_parent() {
    use std::io::Read;
    let interrupted = || Err(io::ErrorKind::Interrupted.into());
    assert!(timed_out(interrupted(), false, false).is_err());
    assert!(timed_out(interrupted(), true, true).is_err());
    let timeout = timed_out(interrupted(), true, false).unwrap();
    assert!(!timeout);
    let report = tempfile::tempdir().unwrap();
    let path = report.path().join("outcome");
    let mut child = Command::new("sh")
        .args([
            "-c",
            r#"trap 'printf "9 0 0 1 0 - -\n" > "$1"; exit 0' TERM; printf x; read line"#,
            "sh",
        ])
        .arg(&path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdout.take().unwrap().read_exact(&mut [0]).unwrap();
    let mut blocked = false;
    let result = stop_supervisor(&mut child, super::CLEANUP, &path, || blocked = true);
    drop(child.stdin.take());
    child.wait().unwrap();
    assert!(result.is_ok() && !blocked && !path.exists());
    assert!(Command::new("true").status().unwrap().success());
}
