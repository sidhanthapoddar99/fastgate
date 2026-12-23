//! One program that a run starts beside its targets and waits for, such as the first start of a
//! tool that its version manager then installs. It takes long, so a stop of the run ends it too.

use super::{LAUNCH, hold_if_stopping, os, reap, stopping, with_children};
use crate::isolation::poll;
use fastgate_base::process::ExitWaiter;
use fastgate_base::sync::lock;
use std::io;
use std::process::{Child, Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Set while such a program runs. The thread that started it ends it when a stop begins.
static RUNS: AtomicBool = AtomicBool::new(false);

/// How long a program that was asked to end is given to do so.
const GRACE: Duration = Duration::from_secs(2);
/// How often a stop and the caller's own work get a turn.
const TURN: Duration = Duration::from_millis(200);

/// Starts `command` and waits until it ends: its status, or `None` when it still ran at `end` and
/// was ended with all that it started. `turn` is called again and again until then. A stop of the
/// run ends the program, and then this never returns.
pub fn aside(
    command: &mut Command,
    end: Instant,
    mut turn: impl FnMut(),
) -> io::Result<Option<ExitStatus>> {
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    let held = lock(&LAUNCH);
    if stopping() {
        drop(held);
        hold_if_stopping();
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut child = fastgate_base::launch::spawn(command)?;
    let pid = child.id() as i32;
    with_children(|children| children.insert(pid));
    RUNS.store(true, Ordering::SeqCst);
    drop(held);
    let waited = waited(&mut child, end, &mut turn);
    if !matches!(waited, Ok(Some(_))) {
        end_group(&mut child);
    }
    let ended = match waited {
        Ok(Some(status)) => Ok(Some(status)),
        waited => reap(child).map_err(io::Error::other).and(waited),
    };
    with_children(|children| children.remove(&pid));
    RUNS.store(false, Ordering::SeqCst);
    hold_if_stopping();
    ended
}

fn waited(
    child: &mut Child,
    end: Instant,
    turn: &mut impl FnMut(),
) -> io::Result<Option<ExitStatus>> {
    let waiter = ExitWaiter::child(child)?;
    while !stopping() && Instant::now() < end {
        if waiter.wait(end.min(Instant::now() + TURN))? {
            return with_children(|_| os::try_wait(child));
        }
        turn();
    }
    Ok(None)
}

/// Asks the group of `child` to end, and kills it when it does not.
fn end_group(child: &mut Child) {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, kill_process_group};
        let group = Pid::from_child(child);
        let _ = kill_process_group(group, Signal::TERM);
        if let Ok(waiter) = ExitWaiter::child(child) {
            let _ = waiter.wait(Instant::now() + GRACE);
        }
        let _ = kill_process_group(group, Signal::KILL);
    }
    #[cfg(windows)]
    let _ = child.kill();
}

/// Waits until the thread that started such a program has ended it.
pub(super) fn wait_for_end() {
    let gone = || !RUNS.load(Ordering::SeqCst);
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
}
