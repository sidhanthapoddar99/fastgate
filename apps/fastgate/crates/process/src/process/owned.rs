//! What a run owns, for stopping it when fastgate is told to stop. Ctrl-C, a parent's timeout or a
//! hang-up ends fastgate alone unless it acts: its children run in groups and cgroups of their
//! own, so they would keep building and testing at full width and hold the build folder's lock.
//!
//! On SIGINT, SIGTERM or SIGHUP, fastgate stops starting processes, kills every process of the
//! run until none is left, stops the run's slice, and exits 130, the shell's code for a run stopped
//! by a signal. When it cannot see that every process ended, it says so.

mod report;

pub use report::{StopReport, on_stop};

use super::scope;
use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

/// Set the moment a signal arrives, before anything is killed.
static STOPPING: AtomicBool = AtomicBool::new(false);
static RETIREMENT_UNKNOWN: AtomicBool = AtomicBool::new(false);

pub fn launches_blocked() -> bool {
    RETIREMENT_UNKNOWN.load(Ordering::SeqCst)
}

pub fn block_launches() {
    RETIREMENT_UNKNOWN.store(true, Ordering::SeqCst);
}

/// Held while a child is started, so a stop waits for a start under way and every later start
/// sees the stop.
static LAUNCH: Mutex<()> = Mutex::new(());

/// The exit code of a run stopped by a signal.
pub const STOPPED_EXIT: i32 = 130;

#[derive(Default)]
struct Owned {
    /// The run's slice, with the claim required to stop it.
    slice: Option<scope::RunSlice>,
    /// The guard is off, so the trees are found through `/proc`.
    unguarded: bool,
}

static OWNED: Mutex<Owned> = Mutex::new(Owned {
    slice: None,
    unguarded: false,
});

/// Starts the thread that stops the run on a signal. Called once per process; a later call does
/// nothing.
pub fn install() -> Result<(), String> {
    static INSTALLED: OnceLock<Result<(), String>> = OnceLock::new();
    INSTALLED.get_or_init(install_watcher).clone()
}

fn install_watcher() -> Result<(), String> {
    install_watcher_with(|watch| {
        std::thread::Builder::new()
            .name("fastgate signals".into())
            .spawn(watch)
    })
}

#[doc(hidden)]
pub fn install_watcher_with(
    spawn: impl FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<std::thread::JoinHandle<()>>,
) -> Result<(), String> {
    let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])
        .map_err(|e| format!("fastgate could not catch SIGINT, SIGTERM and SIGHUP: {e}"))?;
    spawn(Box::new(move || {
        if signals.forever().next().is_some() {
            STOPPING.store(true, Ordering::SeqCst);
            // A start under way ends before anything is killed, so its child is seen.
            drop(LAUNCH.lock());
            let mut retirement = stop_everything();
            let captured = super::capture::stop_scopes();
            if retirement.is_ok() && (!captured || launches_blocked()) {
                retirement =
                    Err("a captured scope or an earlier producer has no retirement proof".into());
            }
            let scratch_fault = clean_scratch(retirement.is_err()).err();
            if report::publish(StopReport {
                retirement,
                scratch_fault,
            }) {
                std::process::exit(STOPPED_EXIT);
            }
        }
    }))
    .map_err(|e| format!("fastgate could not start the signal watcher: {e}"))?;
    Ok(())
}

/// Whether the watcher has begun to stop this process's workloads.
pub fn stopping() -> bool {
    STOPPING.load(Ordering::SeqCst)
}

/// Never returns once a signal has arrived. The signal's thread kills the run's processes, so the
/// run's own thread sees its children end and would report them as failures and exit with their
/// code; it waits here instead, and the signal's thread ends the process with exit 130.
pub fn hold_if_stopping() {
    while STOPPING.load(Ordering::SeqCst) {
        std::thread::park();
    }
}

/// The children fastgate started and has not reaped, by process ID, each the leader of its own
/// group. An unreaped child keeps its ID, so its group can be killed by that ID with no chance of
/// hitting another process, even when the process table cannot be read.
static SCRATCH: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn own_scratch(path: &std::path::Path) {
    let mut owned = SCRATCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *owned = Some(path.to_owned());
}

fn clean_scratch(keep_records: bool) -> Result<(), String> {
    let path = super::lock(&SCRATCH).clone();
    path.map_or(Ok(()), |path| {
        crate::scratch::clean_owned(&path, keep_records).map_err(|error| error.to_string())
    })
}

static CHILDREN: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());

/// Preflight can wait for resources. The final handoff takes a fresh reading once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkPhase {
    Preflight,
    Handoff,
}

/// Starts a child with `start`, unless a stop has begun: then the thread waits here for the signal's
/// thread to end the process, and starts nothing. The child is known from the moment it starts,
/// so a stop that follows kills its group.
pub fn launch(
    start: impl FnOnce() -> io::Result<Child>,
    deadline: Option<std::time::Instant>,
    prepare: impl FnOnce(u32) -> fastgate_diag::Result<()>,
    before_work: impl FnOnce(&mut dyn FnMut() -> fastgate_diag::Result<()>) -> fastgate_diag::Result<()>,
    fault: impl Fn(&io::Error) -> Box<fastgate_diag::Diagnostic>,
) -> fastgate_diag::Result<Child> {
    launch_sampled(start, deadline, prepare, before_work, |_| {}, fault)
}

/// Measure a guarded helper after authorizing its startup shell but before sending EOF.
pub fn launch_sampled(
    start: impl FnOnce() -> io::Result<Child>,
    deadline: Option<std::time::Instant>,
    prepare: impl FnOnce(u32) -> fastgate_diag::Result<()>,
    before_work: impl FnOnce(&mut dyn FnMut() -> fastgate_diag::Result<()>) -> fastgate_diag::Result<()>,
    sample: impl FnOnce(u32),
    fault: impl Fn(&io::Error) -> Box<fastgate_diag::Diagnostic>,
) -> fastgate_diag::Result<Child> {
    let scratch = super::lock(&SCRATCH).clone();
    let mut child = launch_in(
        start,
        scratch.as_deref(),
        deadline,
        prepare,
        before_work,
        fault,
    )?;
    sample(child.id());
    child.stdin.take();
    Ok(child)
}

/// Stage a producer, then open its payload gate through the caller's final authorization.
/// Captures retain the pipe, since some producers also receive framed input after the gate.
pub(super) fn launch_in(
    start: impl FnOnce() -> io::Result<Child>,
    scratch: Option<&std::path::Path>,
    deadline: Option<std::time::Instant>,
    prepare: impl FnOnce(u32) -> fastgate_diag::Result<()>,
    before_work: impl FnOnce(&mut dyn FnMut() -> fastgate_diag::Result<()>) -> fastgate_diag::Result<()>,
    fault: impl Fn(&io::Error) -> Box<fastgate_diag::Diagnostic>,
) -> fastgate_diag::Result<Child> {
    launch_gate(
        start,
        scratch,
        deadline,
        false,
        prepare,
        |open| before_work(&mut || open(b"start\n")),
        fault,
    )
}

pub(super) fn launch_gate(
    start: impl FnOnce() -> io::Result<Child>,
    scratch: Option<&std::path::Path>,
    deadline: Option<std::time::Instant>,
    detached: bool,
    prepare: impl FnOnce(u32) -> fastgate_diag::Result<()>,
    before_work: impl FnOnce(
        &mut dyn FnMut(&[u8]) -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()>,
    fault: impl Fn(&io::Error) -> Box<fastgate_diag::Diagnostic>,
) -> fastgate_diag::Result<Child> {
    let mut child =
        launching(|| stage(start, scratch, deadline, detached)).map_err(|e| fault(&e))?;
    let pid = child.id();
    let result = prepare(pid).and_then(|()| {
        let _held = super::lock(&LAUNCH);
        can_authorize(deadline).map_err(|e| fault(&e))?;
        before_work(&mut |message| {
            can_authorize(deadline).map_err(|e| fault(&e))?;
            child
                .stdin
                .as_mut()
                .ok_or_else(|| fault(&io::Error::other("the producer has no gate pipe")))?
                .write_all(message)
                .map_err(|e| fault(&e))
        })
    });
    if let Err(why) = result {
        child.stdin.take();
        if let Err(cleanup) = reap(child) {
            block_launches();
            return Err(fault(&io::Error::other(format!(
                "{}; {cleanup}",
                why.cause
            ))));
        }
        return Err(why);
    }
    Ok(child)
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
    if let Err(cleanup) = reap(child) {
        block_launches();
        return io::Error::other(format!("{why}; {cleanup}"));
    }
    why
}

fn stage(
    start: impl FnOnce() -> io::Result<Child>,
    scratch: Option<&std::path::Path>,
    deadline: Option<std::time::Instant>,
    detached: bool,
) -> io::Result<Child> {
    if launches_blocked() {
        return Err(io::Error::other(
            "an earlier producer's retirement could not be confirmed",
        ));
    }
    let child = super::reaper::spawn_with(|| {
        can_authorize(deadline)?;
        start()
    })?;
    let pid = child.id() as i32;
    with_children(|c| {
        c.insert(pid);
    });
    if child.stdin.is_some()
        && let Err(why) = record_group(pid, scratch, deadline.filter(|_| detached))
    {
        return Err(refuse(child, why));
    }
    Ok(child)
}

pub(super) fn launching<T>(work: impl FnOnce() -> T) -> T {
    let held = super::lock(&LAUNCH);
    if STOPPING.load(Ordering::SeqCst) {
        drop(held);
        hold_if_stopping();
    }
    work()
}

fn record_group(
    pid: i32,
    scratch: Option<&std::path::Path>,
    session_deadline: Option<std::time::Instant>,
) -> io::Result<()> {
    let start = group_start(pid, session_deadline)?;
    let path = scratch.ok_or_else(|| io::Error::other("the run has no scratch folder"))?;
    crate::scratch::record(
        path,
        &format!("group-{pid}"),
        format!("{pid} {pid} {start}\n").as_bytes(),
    )
}

// The detached launcher sets its session after exec, rather than in Command::spawn.
fn group_start(pid: i32, deadline: Option<std::time::Instant>) -> io::Result<u64> {
    let child = Pid::from_raw(pid).ok_or(io::ErrorKind::InvalidInput)?;
    let flags = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    loop {
        let (group, start) = super::tree::group_start(pid)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::other("the producer's PID could not be observed"))?;
        if group == pid {
            return Ok(start);
        }
        let error = || io::Error::other("the producer did not enter its own process group");
        let deadline = deadline.ok_or_else(error)?;
        can_authorize(Some(deadline))?;
        match waitid(WaitId::Pid(child), flags) {
            Ok(Some(_)) => return Err(error()),
            Ok(None) | Err(rustix::io::Errno::INTR) => {}
            Err(why) => return Err(why.into()),
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        std::thread::sleep(remaining.min(std::time::Duration::from_millis(1)));
    }
}

/// The children started and not yet reaped.
pub fn children() -> BTreeSet<i32> {
    let mut all = BTreeSet::new();
    with_children(|c| all.clone_from(c));
    all
}

/// Signals only direct children. Their PIDs cannot be reused under the reaping lock.
pub(super) fn kill_children() {
    with_children(|children| {
        for &pid in children.iter() {
            kill_unreaped(pid);
        }
    });
}

pub(super) fn kill_child(pid: i32) {
    with_children(|children| {
        if children.contains(&pid) {
            kill_unreaped(pid);
        }
    });
}

fn kill_unreaped(pid: i32) {
    if let Some(pid) = rustix::process::Pid::from_raw(pid) {
        let _ = crate::client::signal_unreaped(pid, rustix::process::Signal::KILL);
    }
}

/// Reaps a known leader. Direct-child signalling and releasing the PID share the same lock.
pub fn reap(mut child: Child) -> Result<(), String> {
    let pid = child.id() as i32;
    let mut result = Ok(());
    let gone = scope::wait(std::time::Duration::from_secs(5), || {
        with_children(
            |children| match super::writes::reaping(|| child.try_wait()) {
                Ok(Some(_)) => {
                    children.remove(&pid);
                    true
                }
                Ok(None) => {
                    if let Err(e) =
                        crate::client::signal_child(&child, rustix::process::Signal::KILL)
                    {
                        result = Err(format!("child {pid} could not be stopped: {e}"));
                    }
                    false
                }
                Err(e) => {
                    result = Err(format!("child {pid} could not be reaped: {e}"));
                    true
                }
            },
        )
    });
    if !gone {
        return Err(format!(
            "child {pid} was still alive after the reap deadline"
        ));
    }
    result
}

pub(super) fn with_children<T>(f: impl FnOnce(&mut BTreeSet<i32>) -> T) -> T {
    match CHILDREN.lock() {
        Ok(mut c) => f(&mut c),
        Err(poisoned) => f(&mut poisoned.into_inner()),
    }
}

/// Prevents signal cleanup from racing between the manager accepting a slice and registration.
pub fn prepare_slice<E>(
    start: impl FnOnce() -> Result<scope::RunSlice, E>,
) -> Result<scope::RunSlice, E> {
    let held = LAUNCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if STOPPING.load(Ordering::SeqCst) {
        drop(held);
        hold_if_stopping();
        unreachable!();
    }
    let slice = start()?;
    own(Some(&slice));
    Ok(slice)
}

/// Records the run's slice, or that the run has none and its trees are found through `/proc`.
pub fn own(slice: Option<&scope::RunSlice>) {
    if let Ok(mut o) = OWNED.lock() {
        o.slice = slice.cloned();
        o.unguarded = slice.is_none();
    }
}

/// Forgets the run's slice once it has stopped.
pub fn release() {
    if let Ok(mut o) = OWNED.lock() {
        *o = Owned::default();
    }
}

/// Kills every process of the run: every recorded child, first, because no failed read can
/// hide those, then the slice or, with the guard off, every descendant, pass after pass
/// until none is seen or the deadline passes.
fn stop_everything() -> Result<(), String> {
    kill_children();
    let o = match OWNED.lock() {
        Ok(o) => (o.slice.clone(), o.unguarded),
        Err(poisoned) => {
            let o = poisoned.into_inner();
            (o.slice.clone(), o.unguarded)
        }
    };
    match o {
        (Some(slice), _) => slice.stop(),
        (None, true) => {
            let mut fault = None;
            let gone = super::retire::kill_adopted(&mut fault);
            match (gone, fault) {
                (_, Some(why)) => Err(why),
                (true, None) => Ok(()),
                (false, None) => Err("processes of the run outlived 5s of kills".to_owned()),
            }
        }
        (None, false) => Ok(()),
    }
}

#[cfg(test)]
mod handoff_tests {
    use super::*;
    use fastgate_diag::{Diagnostic, codes};
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::sync::mpsc::sync_channel;
    use std::time::{Duration, Instant};

    #[test]
    fn pressure_during_the_launch_lock_wait_refuses_the_payload() {
        let scratch = tempfile::tempdir().expect("private launch scratch");
        let marker = scratch.path().join("payload-ran");
        let pressure = AtomicBool::new(false);
        let (staged, ready) = sync_channel(0);
        let (resume, move_to_gate) = sync_channel(0);
        let (released, previous_lock_released) = sync_channel(0);
        let fault = |error: &io::Error| {
            Box::new(Diagnostic::error(
                &codes::run::CANNOT_START,
                error.to_string(),
            ))
        };
        std::thread::scope(|scope| {
            let marker = &marker;
            let pressure = &pressure;
            let scratch = scratch.path();
            let start = scope.spawn(move || {
                launch_in(
                    || {
                        Command::new("sh")
                            .args([
                                "-c",
                                "read -r word && test \"$word\" = start && : > \"$1\"",
                                "fixture",
                            ])
                            .arg(marker)
                            .process_group(0)
                            .stdin(Stdio::piped())
                            .spawn()
                    },
                    Some(scratch),
                    Some(Instant::now() + Duration::from_secs(10)),
                    |_| {
                        assert!(!pressure.load(Ordering::Relaxed), "room at preflight");
                        staged.send(()).unwrap();
                        move_to_gate.recv().unwrap();
                        Ok(())
                    },
                    |allow| {
                        previous_lock_released.recv().unwrap();
                        assert!(
                            LAUNCH.try_lock().is_err(),
                            "the final read must be inside the gate"
                        );
                        if pressure.load(Ordering::Relaxed) {
                            Err(Box::new(Diagnostic::error(
                                &codes::queue::FLOOR_BROKEN,
                                "fixture reserve fell",
                            )))
                        } else {
                            allow()
                        }
                    },
                    fault,
                )
            });
            ready.recv().unwrap();
            let held = super::super::lock(&LAUNCH);
            resume.send(()).unwrap();
            pressure.store(true, Ordering::Relaxed);
            drop(held);
            released.send(()).unwrap();
            let why = start
                .join()
                .unwrap()
                .expect_err("pressure refuses the gated producer");
            assert_eq!(why.code.id, codes::queue::FLOOR_BROKEN.id);
            assert!(!marker.exists(), "a producer ran after admission changed");
        });
    }
}
