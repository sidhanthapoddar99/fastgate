//! One program that a run starts beside its targets and waits for, such as the first start of a
//! tool that its version manager then installs, or a question under a target's `wrap`. A stop of the
//! run ends it at once, with all that it started, also where this process goes on to report.

use super::{LAUNCH, hold_if_stopping, os, reap, with_children};
use crate::isolation::poll;
use fastgate_base::process::{ExitWaiter, Woke};
use fastgate_base::sync::lock;
use std::io::{self, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::sync_channel;
use std::time::{Duration, Instant};

/// How many such programs run. The thread that started one ends it when a stop begins.
static RUN: AtomicUsize = AtomicUsize::new(0);

/// How long a program that was asked to end is given to do so.
const GRACE: Duration = Duration::from_secs(2);
/// How often the caller's own work gets a turn.
const TURN: Duration = Duration::from_millis(200);

/// Starts `command` and waits until it ends: its status, or `None` when it still ran at `end` and
/// was ended. Whatever it started ends with it. `turn` is called again and again until then. A stop
/// of the run ends the program, and is an error of the kind `Interrupted`. Where the stop then ends
/// this process too, this never returns.
pub fn aside(
    command: &mut Command,
    end: Instant,
    turn: impl FnMut(),
) -> io::Result<Option<ExitStatus>> {
    ended(start(command)?, end, turn, || ())
}

/// As [`aside`], for a program that gets `input` on stdin, which must fit into a pipe, and answers on
/// stdout. Gives the answer, or `None` when the program failed or printed more than `most` bytes. An
/// error of the kind `TimedOut` says that it still ran at `end`.
pub fn answered_aside(
    command: &mut Command,
    input: &[u8],
    most: u64,
    end: Instant,
) -> io::Result<Option<Vec<u8>>> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = start(command)?;
    if let Some(mut stdin) = child.stdin.take() {
        // A program that reads none of it may be gone by now.
        let _ = stdin.write_all(input);
    }
    let (sent, read) = sync_channel(1);
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = sent.send(stdout.take(most + 1).read_to_end(&mut bytes).map(|_| bytes));
        });
    }
    let mut bytes = None;
    // Something in the background may still pass the answer on, and is not waited for much longer.
    let last = || bytes = read.recv_timeout(GRACE).ok();
    let status = ended(child, end, || (), last)?;
    let whole = |bytes: &Vec<u8>| bytes.len() as u64 <= most;
    Ok(match (status, bytes) {
        (None, _) => return Err(io::ErrorKind::TimedOut.into()),
        (Some(status), Some(bytes)) if status.success() => Some(bytes?).filter(whole),
        _ => None,
    })
}

/// Starts `command` as the leader of a group of its own, as a program that [`ended`] ends.
fn start(command: &mut Command) -> io::Result<Child> {
    #[cfg(unix)]
    {
        std::os::unix::process::CommandExt::process_group(command, 0);
        super::uncaught::ends_programs_first()?;
    }
    let held = lock(&LAUNCH);
    if fastgate_base::stop::asked() {
        drop(held);
        hold();
        return Err(io::ErrorKind::Interrupted.into());
    }
    let child = fastgate_base::launch::spawn(command)?;
    with_children(|children| children.insert(child.id() as i32));
    RUN.fetch_add(1, Ordering::SeqCst);
    Ok(child)
}

/// Waits as [`aside`] says. `last` runs once the program ended by itself, before all that it left
/// running is killed.
fn ended(
    mut child: Child,
    end: Instant,
    turn: impl FnMut(),
    last: impl FnOnce(),
) -> io::Result<Option<ExitStatus>> {
    let pid = child.id() as i32;
    let exited = exits(&child, end, turn);
    if matches!(exited, Ok(true)) {
        last();
        // Before its exit is read, because its ID names the group only until then.
        kill_group(&mut child);
    } else {
        end_group(&mut child);
    }
    let status = match exited {
        Ok(true) => with_children(|_| os::try_wait(&mut child)),
        exited => reap(child)
            .map_err(io::Error::other)
            .and(exited)
            .map(|_| None),
    };
    with_children(|children| children.remove(&pid));
    RUN.fetch_sub(1, Ordering::SeqCst);
    hold();
    status
}

/// Never returns when a stop ends this process.
fn hold() {
    hold_if_stopping();
    #[cfg(unix)]
    super::uncaught::hold();
}

/// Whether `child` exits before `end`. Its exit stays unread. A stop of the run before that is an
/// error.
fn exits(child: &Child, end: Instant, mut turn: impl FnMut()) -> io::Result<bool> {
    let waiter = ExitWaiter::child(child)?;
    while Instant::now() < end {
        match waiter.wait_or_stop(end.min(Instant::now() + TURN))? {
            Woke::Exited => return Ok(true),
            Woke::Stop => return Err(io::ErrorKind::Interrupted.into()),
            Woke::Late => turn(),
        }
    }
    Ok(false)
}

/// Asks the group of `child` to end, and kills it when it does not.
fn end_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let group = rustix::process::Pid::from_child(child);
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::TERM);
        if let Ok(waiter) = ExitWaiter::child(child) {
            let _ = waiter.wait(Instant::now() + GRACE);
        }
    }
    kill_group(child);
}

/// Kills all that is left of the group of `child`. Windows has no such group, and there only the
/// program itself is killed. That is enough: these programs are short questions and a tool's first
/// start, and what they leave running there holds up nothing of the run.
fn kill_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let group = rustix::process::Pid::from_child(child);
        let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
    }
    #[cfg(windows)]
    let _ = child.kill();
}

/// Waits until each thread that started such a program has ended it.
pub(super) fn wait_for_end() {
    let gone = || RUN.load(Ordering::SeqCst) == 0;
    poll::wait(GRACE + Duration::from_secs(1), gone);
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_program_beside_the_targets_gives_its_status_or_ends_with_its_time() {
        let later = Instant::now() + Duration::from_secs(30);
        let status = aside(&mut sh("exit 3"), later, || ()).unwrap();
        assert_eq!(status.unwrap().code(), Some(3));
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let script = format!("(sleep 1; touch '{}') & sleep 30", left.display());
        let mut turns = 0;
        let soon = Instant::now() + Duration::from_millis(500);
        let ended = aside(&mut sh(&script), soon, || turns += 1).unwrap();
        assert!(ended.is_none() && turns > 0, "{ended:?}, {turns} turns");
        std::thread::sleep(Duration::from_millis(1200));
        assert!(!left.exists(), "what it started ended too");
    }

    #[test]
    fn what_a_program_leaves_running_when_it_ends_well_ends_too() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let script = format!("(sleep 1; touch '{}') & exit 0", left.display());
        let later = Instant::now() + Duration::from_secs(30);
        let status = aside(&mut sh(&script), later, || ()).unwrap();
        assert!(status.unwrap().success());
        std::thread::sleep(Duration::from_millis(1300));
        assert!(!left.exists(), "it went on");
    }

    #[test]
    fn an_answer_comes_from_a_program_that_reads_its_input_or_none_in_time() {
        let ask = |script: &str, wait: Duration| {
            answered_aside(&mut sh(script), b"in", 8, Instant::now() + wait)
        };
        let told = |script: &str| ask(script, Duration::from_secs(30)).unwrap();
        assert_eq!(told("cat; echo"), Some(b"in\n".to_vec()));
        assert_eq!(told("echo none"), Some(b"none\n".to_vec()));
        assert_eq!(told("cat; exit 1"), None);
        assert_eq!(told("echo more than eight"), None);
        // What it left in the background still passes the answer on.
        let late = "exec 3<&0; (sleep 0.3; cat <&3) & exit 0";
        assert_eq!(told(late), Some(b"in".to_vec()));
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let hangs = format!("(sleep 1; touch '{}') & sleep 30", left.display());
        let began = Instant::now();
        let out = ask(&hangs, Duration::from_millis(300)).unwrap_err();
        assert_eq!(out.kind(), io::ErrorKind::TimedOut);
        assert!(began.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(1300));
        assert!(!left.exists(), "it went on");
    }
}
