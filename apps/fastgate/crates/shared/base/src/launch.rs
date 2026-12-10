//! Process creation for callers that already own the command's lifecycle.

use std::io;
use std::process::{Child, Command, ExitStatus, Output};

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    #[cfg(target_os = "linux")]
    return crate::reaper::spawn(command);
    #[cfg(not(target_os = "linux"))]
    return locked(|| command.spawn());
}

/// Capture stdout and stderr. The helper has no input.
pub fn output(command: &mut Command) -> io::Result<Output> {
    #[cfg(target_os = "linux")]
    return crate::reaper::output(command);
    #[cfg(not(target_os = "linux"))]
    {
        use std::process::Stdio;
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        locked(|| command.spawn())?.wait_with_output()
    }
}

/// Runs `start`, which makes a child's pipes and spawns it, under the process-wide spawn lock on
/// macOS. macOS has no `pipe2`, so a pipe is made first and marked close-on-exec after; a spawn in
/// another thread between the two inherits that pipe's end, and the target that owns the pipe then
/// never sees its end of file. Every spawn and every pipe made for one takes this lock there. Linux
/// and Windows make pipes close-on-exec atomically, so they take no lock and their timing stays.
/// Hold it for the spawn alone, never across a wait.
pub fn locked<T>(start: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    #[cfg(target_os = "macos")]
    {
        static SPAWN: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _held = SPAWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        start()
    }
    #[cfg(not(target_os = "macos"))]
    start()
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

#[cfg(test)]
mod tests {
    /// Linux takes no spawn lock: a spawn inside another's start would wait forever under one.
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_takes_no_spawn_lock() {
        let nested = super::locked(|| super::locked(|| Ok(7)));
        assert_eq!(nested.unwrap(), 7);
    }
}
