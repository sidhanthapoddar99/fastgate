//! What Linux adds to a run's ownership: the run's slice, the process group record of each child
//! started under a gate, and the kills that end the run's slice and its adopted trees.

use super::with_children;
use super::{LAUNCH, SCRATCH, STOPPING, block_launches, hold_if_stopping, launches_blocked};
use crate::isolation::systemd::scope;
use fastgate_base::sync::lock;
use std::io::{self, Write};
use std::process::{Child, Command};
use std::sync::Mutex;
use std::sync::atomic::Ordering;

#[derive(Default)]
struct Owned {
    /// Where the run's targets go, with the claims required to stop them.
    slice: Option<scope::RunHome>,
    /// The guard is off, so the trees are found through `/proc`.
    unguarded: bool,
}

static OWNED: Mutex<Owned> = Mutex::new(Owned {
    slice: None,
    unguarded: false,
});

/// Starts a child with `start`, unless a stop has begun: then the thread waits here for the signal's
/// thread to end the process, and starts nothing. The child is known from the moment it starts,
/// so a stop that follows kills its group.
pub fn launch(
    command: &mut Command,
    deadline: Option<std::time::Instant>,
    prepare: impl FnOnce(u32) -> fastgate_diag::Result<()>,
    before_work: impl FnOnce(
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>,
    fault: impl Fn(&io::Error) -> Box<fastgate_diag::Diagnostic>,
) -> fastgate_diag::Result<Opened> {
    let scratch = lock(&SCRATCH).clone();
    launch_in(
        || command.spawn(),
        scratch.as_deref(),
        deadline,
        prepare,
        before_work,
        fault,
    )
}

/// A child whose gate opened, and how long `prepare` took to put it in its place.
#[derive(Debug)]
pub struct Opened {
    pub child: Child,
    pub placing: std::time::Duration,
}

/// Stage a producer, then open its payload gate through the caller's final authorization. The time
/// that `prepare` takes to place it is not the producer's: `before_work` gets `deadline` moved by it.
/// The gate's pipe closes once it opened, so the producer's input is then at its end.
pub(in crate::process) fn launch_in(
    start: impl FnOnce() -> io::Result<Child>,
    scratch: Option<&std::path::Path>,
    deadline: Option<std::time::Instant>,
    prepare: impl FnOnce(u32) -> fastgate_diag::Result<()>,
    before_work: impl FnOnce(
        Option<std::time::Instant>,
        &mut dyn FnMut() -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>,
    fault: impl Fn(&io::Error) -> Box<fastgate_diag::Diagnostic>,
) -> fastgate_diag::Result<Opened> {
    let mut child = launching(|| stage(start, scratch, deadline)).map_err(|e| fault(&e))?;
    let pid = child.id();
    let began = std::time::Instant::now();
    let prepared = prepare(pid);
    let placing = began.elapsed();
    let deadline = deadline.map(|at| crate::process::drain::later(at, placing));
    let result = prepared.and_then(|()| {
        let _held = lock(&LAUNCH);
        can_authorize(deadline).map_err(|e| fault(&e))?;
        before_work(deadline, &mut || {
            can_authorize(deadline).map_err(|e| fault(&e))?;
            // The payload runs from here on, however long it waited at the gate.
            fastgate_base::started::count();
            child
                .stdin
                .as_mut()
                .ok_or_else(|| fault(&io::Error::other("the producer has no gate pipe")))?
                .write_all(b"start\n")
                .map_err(|e| fault(&e))
        })
    });
    child.stdin.take();
    if let Err(mut why) = result {
        if let Some(said) = last_words(&mut child) {
            why.cause = format!("{}: {said}", why.cause);
        }
        if let Err(cleanup) = super::reap(child) {
            block_launches();
            return Err(fault(&io::Error::other(format!(
                "{}; {cleanup}",
                why.cause
            ))));
        }
        return Err(why);
    }
    Ok(Opened { child, placing })
}

/// What a child that ended by itself before its gate opened wrote to stderr, such as why systemd
/// refused its scope. It takes what is there and never waits, because a helper of the child's may
/// still hold the pipe.
fn last_words(child: &mut Child) -> Option<String> {
    use std::io::Read;
    if !crate::isolation::systemd::scope::ended(child.id()) {
        return None;
    }
    let mut stderr = child.stderr.take()?;
    rustix::fs::fcntl_setfl(&stderr, rustix::fs::OFlags::NONBLOCK).ok()?;
    let mut said = [0; 1024];
    let read = stderr.read(&mut said).ok()?;
    let said = String::from_utf8_lossy(&said[..read]).trim().to_owned();
    (!said.is_empty()).then_some(said)
}

fn can_authorize(deadline: Option<std::time::Instant>) -> io::Result<()> {
    if STOPPING.load(Ordering::SeqCst) || launches_blocked() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
        return Err(io::ErrorKind::TimedOut.into());
    }
    Ok(())
}

fn refuse(mut child: Child, why: io::Error) -> io::Error {
    drop(child.stdin.take());
    if let Err(cleanup) = super::reap(child) {
        block_launches();
        return io::Error::other(format!("{why}; {cleanup}"));
    }
    why
}

fn stage(
    start: impl FnOnce() -> io::Result<Child>,
    scratch: Option<&std::path::Path>,
    deadline: Option<std::time::Instant>,
) -> io::Result<Child> {
    if launches_blocked() {
        return Err(io::Error::other(
            "an earlier producer's retirement could not be confirmed",
        ));
    }
    let child = fastgate_base::reaper::spawn_with(|| {
        can_authorize(deadline)?;
        start()
    })?;
    let pid = child.id() as i32;
    with_children(|c| {
        c.insert(pid);
    });
    if child.stdin.is_some()
        && let Err(why) = record_group(pid, scratch)
    {
        return Err(refuse(child, why));
    }
    Ok(child)
}

pub(super) fn record_group(pid: i32, scratch: Option<&std::path::Path>) -> io::Result<()> {
    let start = group_start(pid)?;
    let path = scratch.ok_or_else(|| io::Error::other("the run has no scratch folder"))?;
    crate::scratch::record(
        path,
        &format!("group-{pid}"),
        format!("{pid} {pid} {start}\n").as_bytes(),
    )
}

fn group_start(pid: i32) -> io::Result<u64> {
    let (group, start) = crate::isolation::group::tree::group_start(pid)
        .map_err(io::Error::other)?
        .ok_or_else(|| io::Error::other("the producer's PID could not be observed"))?;
    if group != pid {
        return Err(io::Error::other(
            "the producer did not enter its own process group",
        ));
    }
    Ok(start)
}

pub(crate) fn launching<T>(work: impl FnOnce() -> T) -> T {
    let held = lock(&LAUNCH);
    if STOPPING.load(Ordering::SeqCst) {
        drop(held);
        hold_if_stopping();
    }
    work()
}

/// Signals only direct children. Their PIDs cannot be reused under the reaping lock.
pub(crate) fn kill_children() {
    with_children(|children| {
        for &pid in children.iter() {
            kill_unreaped(pid);
        }
    });
}

pub(crate) fn kill_child(pid: i32) {
    with_children(|children| {
        if children.contains(&pid) {
            kill_unreaped(pid);
        }
    });
}

/// Sends `SIGTERM` to one unreaped direct child's process group. Returns `false` only when the
/// child is no longer tracked or the signal could not be delivered.
pub(crate) fn terminate_child(pid: i32) -> bool {
    with_children(|children| {
        if !children.contains(&pid) {
            return false;
        }
        let Some(id) = rustix::process::Pid::from_raw(pid) else {
            return false;
        };
        matches!(
            rustix::process::kill_process_group(id, rustix::process::Signal::TERM),
            Ok(()) | Err(rustix::io::Errno::SRCH)
        )
    })
}

/// Sends `SIGTERM` to one unreaped direct child process alone (not its process group), so retrying
/// a failed leader never re-signals helpers in the same group that already received `SIGTERM`.
pub(super) fn terminate_child_leader(pid: i32) -> bool {
    with_children(|children| {
        if !children.contains(&pid) {
            return false;
        }
        let Some(id) = rustix::process::Pid::from_raw(pid) else {
            return false;
        };
        matches!(
            rustix::process::kill_process(id, rustix::process::Signal::TERM),
            Ok(()) | Err(rustix::io::Errno::SRCH)
        )
    })
}

fn kill_unreaped(pid: i32) {
    if let Some(pid) = rustix::process::Pid::from_raw(pid) {
        let _ =
            crate::isolation::systemd::client::signal_unreaped(pid, rustix::process::Signal::KILL);
    }
}

/// Whether `child` exited, read inside the write counter's reap transaction.
pub(super) fn try_wait(child: &mut Child) -> io::Result<Option<std::process::ExitStatus>> {
    crate::process::writes::reaping(|| child.try_wait())
}

/// Kills an unreaped leader.
pub(super) fn kill_leader(child: &mut Child) -> Result<(), String> {
    crate::isolation::systemd::client::signal_child(child, rustix::process::Signal::KILL)
        .map_err(|e| e.to_string())
}

/// Prevents signal cleanup from racing between the manager accepting a slice and registration.
pub fn prepare_slice<E>(
    start: impl FnOnce() -> Result<scope::RunHome, E>,
) -> Result<scope::RunHome, E> {
    launching(|| {
        let slice = start()?;
        own(Some(&slice));
        Ok(slice)
    })
}

/// Records the run's slice, or that the run has none and its trees are found through `/proc`.
pub fn own(slice: Option<&scope::RunHome>) {
    let mut o = lock(&OWNED);
    o.slice = slice.cloned();
    o.unguarded = slice.is_none();
}

/// Forgets the run's slice once it has stopped.
pub fn release() {
    *lock(&OWNED) = Owned::default();
}

/// Stops the recorded children and slice, then proves all direct and adopted children retired.
/// A native case shares the enclosing queue allocation and can sit outside this run's slice.
pub(super) fn stop_everything() -> Result<(), String> {
    let (slice, unguarded) = {
        let o = lock(&OWNED);
        (o.slice.clone(), o.unguarded)
    };
    if slice.is_none() && !unguarded {
        kill_children();
        return Ok(());
    }
    if !super::polite::stop_tree(slice.as_ref(), crate::process::retirement_grace()) {
        kill_children();
    }
    let slice = match slice {
        Some(slice) => slice.stop(),
        None => Ok(()),
    };
    let mut fault = None;
    let gone = crate::isolation::group::retire::kill_adopted_with(&mut fault, reap_exited_children);
    slice.and(match (gone, fault) {
        (_, Some(why)) => Err(why),
        (true, None) => Ok(()),
        (false, None) => Err("processes of the run outlived 5s of kills".to_owned()),
    })
}

/// Consumes the exit of each started child that has ended, and forgets it. Only a stop does this:
/// a thread that owns such a child is held for good once a stop begins, so none reads it again,
/// and an ended child left unreaped keeps the kernel from showing that the run has no child left.
/// A child that is no longer this process's is forgotten too, so its ID is never signalled.
pub(super) fn reap_exited_children() {
    with_children(reap_exited);
}

fn reap_exited(children: &mut std::collections::BTreeSet<i32>) {
    use rustix::process::{Pid, WaitId, waitid};
    children.retain(|&pid| {
        let Some(id) = Pid::from_raw(pid) else {
            return false;
        };
        let waited = crate::process::writes::reaping(|| {
            waitid(WaitId::Pid(id), fastgate_base::reaper::WAIT_EXIT)
        });
        !matches!(waited, Ok(Some(_)) | Err(rustix::io::Errno::CHILD))
    });
}

/// Removes the run's private scratch, keeping its records when retirement was not proved.
pub(super) fn clean_scratch(path: &std::path::Path, keep_records: bool) -> Result<(), String> {
    crate::scratch::clean_owned(path, keep_records).map_err(|error| error.to_string())
}

#[cfg(test)]
mod last_word_tests {
    use super::*;
    use std::process::{Command, Stdio};

    fn child(script: &str) -> Child {
        Command::new("sh")
            .args(["-c", script])
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("a child")
    }

    /// The helper keeps the child's stderr open until this test closes its stdin, so it cannot end
    /// before the read does, and it never outlives the test.
    #[test]
    fn an_ended_child_is_quoted_without_waiting_for_its_helper() {
        let limit = std::time::Duration::from_secs(30);
        let mut refused =
            child("exec 3<&0; cat <&3 >/dev/null & echo ' no such property ' >&2; exit 1");
        let helper = refused.stdin.take().expect("the helper's stdin");
        let over = crate::isolation::poll::wait(limit, || {
            crate::isolation::systemd::scope::ended(refused.id())
        });
        assert!(over, "the child ends by itself");
        std::thread::scope(|scope| {
            let said = scope.spawn(|| last_words(&mut refused));
            let at_once = crate::isolation::poll::wait(limit, || said.is_finished());
            drop(helper);
            assert!(at_once, "the read waited for the helper");
            assert_eq!(said.join().unwrap().as_deref(), Some("no such property"));
        });
        refused.wait().expect("reaped");
    }

    #[test]
    fn a_running_child_is_not_quoted() {
        let mut running = child("echo early >&2; exec sleep 10");
        assert_eq!(last_words(&mut running), None);
        running.kill().expect("killed");
        running.wait().expect("reaped");
    }
}

#[cfg(test)]
mod stop_reap_tests {
    use super::reap_exited;
    use std::collections::BTreeSet;
    use std::process::Command;
    use std::time::{Duration, Instant};

    /// Waits until the kernel shows `pid` ended and unreaped, without reaping it.
    fn ended(pid: i32) {
        use rustix::process::{Pid, WaitId, waitid};
        let id = Pid::from_raw(pid).expect("a process ID");
        let end = Instant::now() + Duration::from_secs(10);
        while !matches!(
            waitid(WaitId::Pid(id), fastgate_base::reaper::OBSERVE_EXIT),
            Ok(Some(_))
        ) {
            assert!(Instant::now() < end, "the child never ended");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_stop_reaps_the_ended_children_a_held_owner_left_and_keeps_the_running_ones() {
        let mut done = fastgate_base::reaper::spawn(&mut Command::new("true")).expect("true");
        let mut running =
            fastgate_base::reaper::spawn(Command::new("sleep").arg("30")).expect("sleep");
        let (done_pid, running_pid) = (done.id() as i32, running.id() as i32);
        ended(done_pid);
        let mut children = BTreeSet::from([done_pid, running_pid]);
        reap_exited(&mut children);
        assert_eq!(children, BTreeSet::from([running_pid]));
        assert!(
            done.try_wait().is_err(),
            "the ended child was reaped, so the kernel shows no child left there"
        );
        running.kill().expect("killed");
        ended(running_pid);
        reap_exited(&mut children);
        assert!(children.is_empty());
        assert!(running.try_wait().is_err());
    }
}
