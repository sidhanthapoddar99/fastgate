//! Process creation for callers that already own the command's lifecycle.

use std::io;
use std::io::Read;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

/// What comes before every start of a child. What the live view was handed is for itself alone,
/// and a process cannot take a variable out of its own environment safely while others read it.
fn begin(command: &mut Command) {
    use crate::env::VIEW_ENV;
    static HANDED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os(VIEW_ENV).is_some());
    crate::trace::observe_command(command);
    if *HANDED {
        command.env_remove(VIEW_ENV);
    }
}

pub fn spawn(command: &mut Command) -> io::Result<Child> {
    begin(command);
    #[cfg(target_os = "linux")]
    return crate::reaper::spawn(command);
    #[cfg(not(target_os = "linux"))]
    return locked(|| command.spawn());
}

/// Starts a program that outlives this one: it has no input, its output goes nowhere, and nobody
/// waits for it. On Windows it gets no console and a low priority here, because a program there
/// cannot leave its starter's console by itself; elsewhere the program does both when it starts.
pub fn detached(command: &mut Command) -> io::Result<()> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED: u32 = 0x0000_0008;
        const OWN_GROUP: u32 = 0x0000_0200;
        const BELOW_NORMAL: u32 = 0x0000_4000;
        command.creation_flags(DETACHED | OWN_GROUP | BELOW_NORMAL);
    }
    spawn(command).map(drop)
}

/// Capture stdout and stderr. The helper has no input.
pub fn output(command: &mut Command) -> io::Result<Output> {
    begin(command);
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

/// Why [`bounded`] has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    NotStarted,
    NoOutput,
    /// It still ran at the deadline, so it was stopped.
    Late,
    NotWaited,
    Unreadable,
    /// It succeeded but printed more than `max` bytes.
    TooLong,
}

/// Runs a helper that answers on stdout, with at most `max` bytes of it read and at most `limit`
/// of its time: its exit status and its output. The caller sets stdin and stderr. A helper still
/// running at the deadline is stopped. Its output must also end by the deadline: a descendant that
/// still holds the pipe then makes the answer late, and the reader is left to end with the pipe,
/// so it cannot hold the caller.
pub fn bounded(
    command: &mut Command,
    max: u64,
    limit: Duration,
) -> Result<(ExitStatus, Vec<u8>), Unanswered> {
    command.stdout(Stdio::piped());
    let mut child = spawn(command).map_err(|_| Unanswered::NotStarted)?;
    let stdout = child.stdout.take().ok_or(Unanswered::NoOutput)?;
    let (sent, read) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = sent.send(stdout.take(max + 1).read_to_end(&mut bytes).map(|_| bytes));
    });
    let deadline = Instant::now() + limit;
    let status = match wait_until(&mut child, deadline) {
        Ok(Some(status)) => status,
        late => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(match late {
                Ok(_) => Unanswered::Late,
                Err(_) => Unanswered::NotWaited,
            });
        }
    };
    let left = deadline.saturating_duration_since(Instant::now());
    let bytes = match read.recv_timeout(left) {
        Ok(read) => read.map_err(|_| Unanswered::Unreadable)?,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => return Err(Unanswered::Late),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return Err(Unanswered::Unreadable),
    };
    // A helper that failed answers with its status, whatever it printed.
    if status.success() && bytes.len() as u64 > max {
        return Err(Unanswered::TooLong);
    }
    Ok((status, bytes))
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
mod handed_tests {
    use crate::env::VIEW_ENV;
    use std::process::Command;

    /// A copy of this test program, started as a restart starts the live view, starts two
    /// children, and neither sees what the view was handed.
    #[test]
    fn what_the_view_was_handed_stays_out_of_what_it_starts() {
        let name = "launch::handed_tests::what_the_view_was_handed_stays_out_of_what_it_starts";
        let asks = || {
            let mut sh = Command::new("sh");
            sh.args(["-c", &format!("test -z \"${{{VIEW_ENV}+set}}\"")]);
            sh
        };
        if std::env::var_os(VIEW_ENV).is_some() {
            assert!(super::output(&mut asks()).unwrap().status.success());
            assert!(super::status(&mut asks()).unwrap().success());
            return;
        }
        let own = std::env::current_exe().expect("this program");
        let ran = Command::new(own)
            .args(["--exact", name, "--nocapture"])
            .env(VIEW_ENV, "page=Runs\n")
            .output()
            .expect("run the copy");
        let text = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success(), "{text}");
        assert!(text.contains("1 passed"), "the copy ran the test: {text}");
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

#[cfg(all(test, unix))]
mod bounded_tests {
    use super::{Unanswered, bounded};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command
            .args(["-c", script])
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        command
    }

    #[test]
    fn a_bounded_helper_answers_within_its_bytes_and_its_time() {
        let (status, bytes) =
            bounded(&mut sh("printf 'unix\\n'"), 64, Duration::from_secs(30)).expect("an answer");
        assert!(status.success());
        assert_eq!(bytes, b"unix\n");
        let long = bounded(&mut sh("printf '%080d'"), 64, Duration::from_secs(30));
        assert_eq!(long.unwrap_err(), Unanswered::TooLong);
        // A helper still running at the deadline is stopped.
        let began = Instant::now();
        let stuck = bounded(&mut sh("exec sleep 30"), 64, Duration::from_millis(100));
        assert_eq!(stuck.unwrap_err(), Unanswered::Late);
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    /// A helper that exits at once but leaves a child holding its output open is not waited for
    /// past the deadline either.
    #[test]
    fn a_child_left_holding_the_output_does_not_hold_the_caller() {
        let dir = std::env::temp_dir().join(format!("fg-bounded-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pid = dir.join("pid");
        let script = format!("sleep 30 & echo $! > '{}'; exit 0", pid.display());
        let (sent, answer) = std::sync::mpsc::channel();
        let mut command = sh(&script);
        std::thread::spawn(move || {
            let _ = sent.send(bounded(&mut command, 64, Duration::from_millis(200)));
        });
        let answer = answer.recv_timeout(Duration::from_secs(10));
        // The child is stopped by its recorded ID, so the test leaves nothing running.
        let child = std::fs::read_to_string(&pid).unwrap();
        let killed = Command::new("kill").arg(child.trim()).status().unwrap();
        assert!(killed.success());
        std::fs::remove_dir_all(&dir).unwrap();
        let answer = answer.expect("the capture returned by its deadline");
        assert_eq!(answer.unwrap_err(), Unanswered::Late);
    }
}
