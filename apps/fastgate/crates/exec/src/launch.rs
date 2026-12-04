//! Process creation for callers that already own the command's lifecycle.

use std::io;
use std::process::{Child, Command, ExitStatus, Output};

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    #[cfg(target_os = "linux")]
    return crate::process::reaper::spawn(command);
    #[cfg(not(target_os = "linux"))]
    return command.spawn();
}

/// Capture stdout and stderr. The helper has no input.
pub fn output(command: &mut Command) -> io::Result<Output> {
    #[cfg(target_os = "linux")]
    return crate::process::reaper::output(command);
    #[cfg(not(target_os = "linux"))]
    return command.output();
}

pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    spawn(command)?.wait()
}

#[cfg(unix)]
pub fn replace(command: &mut Command) -> io::Error {
    use std::os::unix::process::CommandExt;
    command.exec()
}

/// Restart this executable with the original program name and inherited descriptors.
#[cfg(target_os = "linux")]
pub fn replace_current(configure: impl FnOnce(&mut Command)) -> io::Error {
    use std::os::unix::process::CommandExt;

    let mut command = Command::new("/proc/self/exe");
    command.arg0(std::env::args_os().next().unwrap_or_default());
    configure(&mut command);
    replace(&mut command)
}
