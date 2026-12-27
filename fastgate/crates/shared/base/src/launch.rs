//! Process creation for callers that already own the command's lifecycle.

use crate::stop::Until;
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
    {
        crate::started::count();
        locked(|| command.spawn())
    }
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
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if crate::started::is_question() {
        return ask(command)?.answer();
    }
    spawn(command)?.wait_with_output()
}

/// A program that was asked a question and has not answered yet.
#[derive(Debug)]
pub struct Asked {
    child: Child,
    /// Whether a stop ends it.
    stops: bool,
}

/// Starts `command`, which only answers a question, on the pipes that the caller sets. When somebody asks this
/// process to end ([`crate::stop`]), the question ends too. One that starts after that gets its answer,
/// because a clean-up asks as well.
pub fn ask(command: &mut Command) -> io::Result<Asked> {
    // Before the start, so a request that comes just after it counts.
    let stops = !crate::stop::asked();
    let child = crate::started::asking(|| spawn(command))?;
    Ok(Asked { child, stops })
}

impl Asked {
    pub fn stdin(&mut self) -> Option<std::process::ChildStdin> {
        self.child.stdin.take()
    }

    /// All that it prints and its status. An error of the kind `Interrupted` says that a stop ended it.
    pub fn answer(mut self) -> io::Result<Output> {
        if !self.stops {
            return self.child.wait_with_output();
        }
        let (stdout, stderr) = self.read().map_err(|why| {
            end(&mut self.child);
            match why.kind() {
                io::ErrorKind::ConnectionAborted => io::ErrorKind::Interrupted.into(),
                _ => why,
            }
        })?;
        let status = self.child.wait()?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    }

    fn read(&mut self) -> io::Result<(Vec<u8>, Vec<u8>)> {
        fn all<R>(pipe: Option<R>) -> io::Result<Vec<u8>>
        where
            Until<R>: Read,
        {
            let mut bytes = Vec::new();
            if let Some(pipe) = pipe {
                Until(pipe).read_to_end(&mut bytes)?;
            }
            Ok(bytes)
        }
        let (stdout, stderr) = (self.child.stdout.take(), self.child.stderr.take());
        std::thread::scope(|scope| {
            let stderr = std::thread::Builder::new().spawn_scoped(scope, || all(stderr))?;
            let stdout = all(stdout);
            let stderr = stderr.join();
            Ok((stdout?, stderr.map_err(|_| io::ErrorKind::Other)??))
        })
    }
}

/// Asks `child` to end, so that Git takes its lock files away, and kills it when it does not.
fn end(child: &mut Child) {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, kill_process};
        let _ = kill_process(Pid::from_child(child), Signal::TERM);
        let soon = Instant::now() + Duration::from_secs(2);
        let _ = crate::process::ExitWaiter::child(child).and_then(|waiter| waiter.wait(soon));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Why [`bounded`] has no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unanswered {
    NotStarted,
    NoOutput,
    /// It still ran at the deadline, so it was stopped.
    Late,
    /// This process was asked to end ([`crate::stop`]), so the question was stopped, or never started.
    Stopped,
    NotWaited,
    Unreadable,
    /// It succeeded but printed more than `max` bytes.
    TooLong,
}

/// Runs a helper that answers on stdout, with at most `max` bytes of it read and at most `limit`
/// of its time: its exit status and its output. The caller sets stdin and stderr. A helper still
/// running at the deadline, or when this process is asked to end, is stopped. Its output must also
/// end by the deadline. On Unix, stop the helper's whole process group if a descendant keeps
/// the pipe open, even when the helper itself has already exited.
pub fn bounded(
    command: &mut Command,
    max: u64,
    limit: Duration,
) -> Result<(ExitStatus, Vec<u8>), Unanswered> {
    if crate::stop::asked() {
        return Err(Unanswered::Stopped);
    }
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    command.stdout(Stdio::piped());
    let mut child = spawn(command).map_err(|_| Unanswered::NotStarted)?;
    let stdout = child.stdout.take().ok_or(Unanswered::NoOutput)?;
    let stdout = Until(stdout);
    let (sent, read) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = sent.send(stdout.take(max + 1).read_to_end(&mut bytes).map(|_| bytes));
    });
    let deadline = Instant::now() + limit;
    // Keep the leader unreaped until both exit and EOF. Its ID cannot be recycled
    // for a different process group while we may still have to send a signal.
    let bytes = answered(&child, deadline, read).inspect_err(|_| {
        #[cfg(unix)]
        {
            use rustix::process::{Pid, Signal, kill_process_group};
            let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    })?;
    let status = child.wait().map_err(|_| Unanswered::NotWaited)?;
    // A helper that failed answers with its status, whatever it printed.
    if status.success() && bytes.len() as u64 > max {
        return Err(Unanswered::TooLong);
    }
    Ok((status, bytes))
}

fn answered(
    child: &Child,
    deadline: Instant,
    read: std::sync::mpsc::Receiver<io::Result<Vec<u8>>>,
) -> Result<Vec<u8>, Unanswered> {
    use crate::process::{ExitWaiter, Woke};
    match ExitWaiter::child(child).and_then(|waiter| waiter.wait_or_stop(deadline)) {
        Ok(Woke::Exited) => {}
        Ok(Woke::Stop) => return Err(Unanswered::Stopped),
        Ok(Woke::Late) => return Err(Unanswered::Late),
        Err(_) => return Err(Unanswered::NotWaited),
    }
    let left = deadline.saturating_duration_since(Instant::now());
    match read.recv_timeout(left) {
        Ok(Err(_)) if crate::stop::asked() => Err(Unanswered::Stopped),
        Ok(read) => read.map_err(|_| Unanswered::Unreadable),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(Unanswered::Late),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(Unanswered::Unreadable),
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
        // A deadline must retire the process holding the pipe, even if its parent exited.
        let child = std::fs::read_to_string(&pid).unwrap();
        let pid = child.trim().parse().unwrap();
        let stopped = crate::process::Identity::of(pid)
            .unwrap()
            .is_none_or(|who| {
                let waiter = crate::process::ExitWaiter::new(&who).unwrap();
                waiter
                    .wait(Instant::now() + Duration::from_secs(1))
                    .unwrap()
            });
        if !stopped {
            let _ = Command::new("kill").arg(child.trim()).status();
        }
        std::fs::remove_dir_all(&dir).unwrap();
        let answer = answer.expect("the capture returned by its deadline");
        assert_eq!(answer.unwrap_err(), Unanswered::Late);
        assert!(stopped, "a helper left a child holding its pipe");
    }
}

#[cfg(all(test, unix))]
mod stop_tests {
    use super::{Unanswered, ask, bounded, output};
    use crate::started::asking;
    use std::io::ErrorKind;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::Duration;

    const LONG: Duration = Duration::from_mins(10);

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]).stdin(Stdio::null());
        command.stderr(Stdio::null());
        command
    }

    /// A copy of this test program is asked to end, because nobody can take a request back. What hangs
    /// says first that it runs.
    #[test]
    fn a_question_under_way_ends_when_this_process_is_asked_to_end() {
        const COPY: &str = "FG_TEST_STOPPED_IN";
        if let Some(folder) = std::env::var_os(COPY) {
            return asked_to_end(Path::new(&folder));
        }
        let folder = tempfile::tempdir().unwrap();
        let name =
            "launch::stop_tests::a_question_under_way_ends_when_this_process_is_asked_to_end";
        let mut copy = Command::new(std::env::current_exe().expect("this program"));
        copy.args(["--exact", name, "--nocapture"]);
        let ran = copy.env(COPY, folder.path()).output().expect("the copy");
        let text = String::from_utf8_lossy(&ran.stdout);
        assert!(ran.status.success(), "{text}");
        assert!(text.contains("1 passed"), "the copy ran the test: {text}");
    }

    fn asked_to_end(folder: &Path) {
        let hangs = |name: &str, script: &str| {
            let file = folder.join(name);
            (sh(&format!("exec 3> '{}'; {script}", file.display())), file)
        };
        let (mut limited, first) = hangs("limited", "echo $$ >&3; exec sleep 600");
        // It ends, and what it started holds its output.
        let (mut held, second) = hangs("held", "sleep 600 & echo $! >&3");
        let (mut plain, third) = hangs("plain", "echo $$ >&3; exec sleep 600");
        let (mut writes, fourth) = hangs("writes", "echo $$ >&3; exec sleep 1");
        let holds = second.clone();
        std::thread::scope(|scope| {
            let limited = scope.spawn(move || bounded(&mut limited, 64, LONG));
            let held = scope.spawn(move || bounded(&mut held, 64, LONG));
            let plain = scope.spawn(move || asking(|| output(&mut plain)));
            let writes = scope.spawn(move || output(&mut writes));
            for file in [first, second, third, fourth] {
                while !std::fs::read_to_string(&file).is_ok_and(|pid| pid.ends_with('\n')) {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            let unread = ask(sh("exec sleep 600").stdout(Stdio::piped())).unwrap();
            assert!(!crate::stop::asked());
            crate::stop::ask();
            assert!(crate::stop::asked());
            assert_eq!(limited.join().unwrap().unwrap_err(), Unanswered::Stopped);
            assert_eq!(held.join().unwrap().unwrap_err(), Unanswered::Stopped);
            let plain = plain.join().unwrap().unwrap_err();
            assert_eq!(plain.kind(), ErrorKind::Interrupted);
            // Nobody read it before the request.
            let unread = unread.answer().unwrap_err();
            assert_eq!(unread.kind(), ErrorKind::Interrupted);
            // It is no question, so it goes on to its end.
            assert!(writes.join().unwrap().unwrap().status.success());
        });
        let holds = std::fs::read_to_string(holds).unwrap();
        let _ = Command::new("kill").arg(holds.trim()).status();
        // A clean-up may still ask what has no limit.
        let later = asking(|| output(&mut sh("echo yes"))).unwrap();
        assert_eq!(later.stdout, b"yes\n");
        let later = bounded(&mut sh("echo yes"), 64, LONG);
        assert_eq!(later.unwrap_err(), Unanswered::Stopped);
    }
}
