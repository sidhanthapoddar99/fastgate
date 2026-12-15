//! A long-lived case supervisor: it runs one case at a time, each the leader of its own process
//! group, and is the subreaper of every process a case leaves. A case ends only once this process
//! has no child left, so whatever it adopts during the next case belongs to that case alone. Any
//! case it could not supervise is answered with why, and then the supervisor ends, so a supervisor
//! whose state is in doubt never runs another case.

use super::unix::{self, Limits, Watch};
use super::wire::{self, Case};
use fastgate_base::env::NATIVE_CASE_ENV_PREFIX;
use fastgate_opens::{Recorder, Scope};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

/// Serves cases until the parent closes its end of the control socket, which is this process's
/// standard input.
pub(super) fn serve() -> io::Result<()> {
    let control = UnixStream::from(std::io::stdin().as_fd().try_clone_to_owned()?);
    let mut watch = Watch::install()?;
    let mut recording = Recording::default();
    loop {
        watch.idle(control.as_fd())?;
        let Some(mut case) = wire::receive_case(&control)? else {
            return Ok(());
        };
        let record = case.record.take();
        let before = super::unix_usage();
        let limits = Limits {
            cap: case.cap,
            grace: case.grace,
        };
        let outcome = unix::run_case(
            &mut watch,
            control.as_fd(),
            || recording.spawn(case, record.as_ref().map(|(_, scope)| scope)),
            limits,
            Some(before),
        );
        if let Some((file, _)) = record
            && outcome.is_ok()
        {
            // The parent reads a file that is not there as a case without a record.
            let _ = std::fs::write(file, recording.take());
        }
        wire::answer(&control, &outcome)?;
        outcome?;
    }
}

/// The recorder of this supervisor, started for the first case that asks for it.
#[derive(Default)]
struct Recording(Option<Result<Recorder, String>>);

impl Recording {
    /// Starts the case, under the recorder when it has a `scope` and this machine allows one.
    fn spawn(&mut self, case: Case, scope: Option<&Scope>) -> io::Result<Child> {
        let mut command = command(case)?;
        let Some(scope) = scope else {
            return command.spawn();
        };
        match self.0.get_or_insert_with(Self::start) {
            Ok(recorder) => recorder.spawn(command, scope.clone()),
            Err(_) => command.spawn(),
        }
    }

    fn start() -> Result<Recorder, String> {
        Recorder::start().map_err(|why| {
            format!("this machine does not let fastgate see which files a test opens ({why})")
        })
    }

    /// What the last recorded case opened, as the parent reads it. The case and all that it left
    /// have ended.
    fn take(&self) -> Vec<u8> {
        match &self.0 {
            Some(Ok(recorder)) => [&b"+"[..], &recorder.take().encode()].concat(),
            Some(Err(why)) => format!("-{why}").into(),
            None => b"-nothing was recorded".into(),
        }
    }
}

/// Makes the case's command with the environment a supervisor started for it alone would have given it:
/// this process's own variables, each case variable under the case prefix as well as under its own
/// name, and every prefixed variable this process inherited under its own name. The supervisor's
/// copies of the output pipes close once the case holds them.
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
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .process_group(0);
    if isolated {
        command
            .env_clear()
            .envs(environment.iter().map(|(name, value)| (name, value)));
    } else {
        for name in &removed {
            command.env_remove(name);
        }
        command
            .envs(environment.iter().map(|(name, value)| {
                let mut prefixed = std::ffi::OsString::from(NATIVE_CASE_ENV_PREFIX);
                prefixed.push(name);
                (prefixed, value)
            }))
            .envs(std::env::vars_os().filter_map(|(key, value)| {
                key.to_str()?
                    .strip_prefix(NATIVE_CASE_ENV_PREFIX)
                    .map(|key| (key.to_owned(), value))
            }))
            .envs(environment.iter().map(|(name, value)| (name, value)));
    }
    Ok(command)
}
