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
