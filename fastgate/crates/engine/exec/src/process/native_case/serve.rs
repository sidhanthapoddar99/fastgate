//! A long-lived case supervisor: it runs one case at a time, each the leader of its own process
//! group, and is the subreaper of every process a case leaves. A case ends only once this process
//! has no child left, so whatever it adopts during the next case belongs to that case alone. Any
//! case it could not supervise is answered with why, and then the supervisor ends, so a supervisor
//! whose state is in doubt never runs another case.

use super::unix::{self, Limits, Watch};
use super::wire::{self, Case};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

/// Serves cases until the parent closes its end of the control socket, which is this process's
/// standard input, or the socket `name` for a supervisor that a wrap started.
pub(super) fn serve(name: Option<&str>) -> io::Result<()> {
    let mut watch = Watch::install()?;
    let control = match name {
        Some(name) => super::pooled::wrapped::connect(name)?,
        None => UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?),
    };
    loop {
        watch.idle(control.as_fd())?;
        let Some(case) = wire::receive_case(&control)? else {
            return Ok(());
        };
        let before = super::unix_usage();
        let limits = Limits {
            cap: case.cap,
            grace: case.grace,
        };
        let outcome = unix::run_case(
            &mut watch,
            control.as_fd(),
            || command(case)?.spawn(),
            limits,
            Some(before),
        );
        wire::answer(&control, &outcome)?;
        outcome.map_err(|failed| failed.error)?;
    }
}

/// Pooled cases receive their settings from the current wire request alone.
fn command(case: Case) -> io::Result<Command> {
    let Case {
        isolated,
        removed,
        cwd,
        argv,
        environment,
        stdout,
        stderr,
        ..
    } = case;
    let (program, arguments) = argv.split_first().ok_or(io::ErrorKind::InvalidInput)?;
    let mut command = Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .process_group(0);
    if !cwd.is_empty() {
        command.current_dir(cwd);
    }
    if isolated {
        command.env_clear();
    } else {
        for name in &removed {
            command.env_remove(name);
        }
    }
    command.envs(environment);
    Ok(command)
}
