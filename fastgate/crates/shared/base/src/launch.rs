//! Process creation for callers that already own the command's lifecycle.

use std::io;
use std::process::{Child, Command, ExitStatus, Output};
use std::time::Instant;

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    crate::trace::observe_command(command);
    #[cfg(target_os = "linux")]
    return crate::reaper::spawn(command);
    #[cfg(not(target_os = "linux"))]
    return locked(|| command.spawn());
}

/// Capture stdout and stderr. The helper has no input.
pub fn output(command: &mut Command) -> io::Result<Output> {
    crate::trace::observe_command(command);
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
        let _held = crate::sync::lock(&SPAWN);
        start()
    }
    #[cfg(not(target_os = "macos"))]
    start()
}

pub fn status(command: &mut Command) -> io::Result<ExitStatus> {
    spawn(command)?.wait()
}

/// Waits until `child` exits or `deadline` passes, woken by the exit itself rather than by polling.
/// Its status, or `None` while it still runs at the deadline; the caller decides whether to kill
/// it. `child` must not have been waited for yet, so its ID still names it.
pub fn wait_until(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    if crate::process::ExitWaiter::child(child)?.wait(deadline)? {
        child.wait().map(Some)
    } else {
        child.try_wait()
    }
}

#[cfg(unix)]
pub fn replace(command: &mut Command) -> io::Error {
    use std::os::unix::process::CommandExt;
    command.exec()
}

/// Restart this executable with the original program name and inherited descriptors.
#[cfg(unix)]
pub fn replace_current(configure: impl FnOnce(&mut Command)) -> io::Error {
    use std::os::unix::process::CommandExt;

    let program = if cfg!(target_os = "linux") {
        std::path::PathBuf::from("/proc/self/exe")
    } else {
        match std::env::current_exe() {
            Ok(program) => program,
            Err(error) => return error,
        }
    };
    let mut command = Command::new(program);
    command.arg0(std::env::args_os().next().unwrap_or_default());
    configure(&mut command);
    replace(&mut command)
}

/// Restart this executable with the same standard streams. Windows cannot replace a running
/// image, so the restart runs as a child and this process exits with its code; a caller sees one
/// run either way. Returns only when the restart could not start.
#[cfg(windows)]
pub fn replace_current(configure: impl FnOnce(&mut Command)) -> io::Error {
    let program = match std::env::current_exe() {
        Ok(program) => program,
        Err(error) => return error,
    };
    let mut command = Command::new(program);
    configure(&mut command);
    match status(&mut command) {
        Ok(ended) => std::process::exit(ended.code().unwrap_or(1)),
        Err(error) => error,
    }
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

#[cfg(all(test, unix))]
mod wait_tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> std::process::Child {
        let mut command = Command::new("sh");
        command.args(["-c", script]).stdin(Stdio::null());
        super::spawn(&mut command).expect("sh starts")
    }

    #[test]
    fn a_wait_returns_at_the_exit_and_leaves_a_child_running_at_the_deadline() {
        let mut quick = sh("exit 3");
        let status = super::wait_until(&mut quick, Instant::now() + Duration::from_secs(30));
        assert_eq!(status.unwrap().and_then(|s| s.code()), Some(3));

        let mut slow = sh("exec sleep 30");
        let began = Instant::now();
        let status = super::wait_until(&mut slow, began + Duration::from_millis(100));
        assert!(status.unwrap().is_none(), "still running at the deadline");
        assert!(began.elapsed() < Duration::from_secs(10));
        slow.kill().unwrap();
        assert!(
            super::wait_until(&mut slow, Instant::now() + Duration::from_secs(30))
                .unwrap()
                .is_some()
        );
    }
}
