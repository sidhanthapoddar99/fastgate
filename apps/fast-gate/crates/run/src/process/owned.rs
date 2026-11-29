//! What a run owns, for stopping it when fast-gate is told to stop. Ctrl-C, a parent's timeout or a
//! hang-up ends fast-gate alone unless it acts: its children run in groups and cgroups of their
//! own, so they would keep building and testing at full width and hold the build folder's lock.
//!
//! On SIGINT, SIGTERM or SIGHUP, fast-gate stops starting processes, kills every process of the
//! run until none is left, stops the run's slice, and exits 130, the shell's code for a run stopped
//! by a signal. When it cannot see that every process ended, it says so.

use super::scope;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};

/// Set the moment a signal arrives, before anything is killed.
static STOPPING: AtomicBool = AtomicBool::new(false);

/// Held while a child is started, so a stop waits for a start under way and every later start
/// sees the stop.
static LAUNCH: Mutex<()> = Mutex::new(());

/// The exit code of a run stopped by a signal.
pub const STOPPED_EXIT: i32 = 130;

#[derive(Default)]
struct Owned {
    /// The run's slice, by name and folder.
    slice: Option<(String, PathBuf)>,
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
    static ONCE: Once = Once::new();
    let mut result = Ok(());
    ONCE.call_once(|| {
        result = Signals::new([SIGINT, SIGTERM, SIGHUP])
            .map(|mut signals| {
                std::thread::spawn(move || {
                    if signals.forever().next().is_some() {
                        STOPPING.store(true, Ordering::SeqCst);
                        // A start under way ends before anything is killed, so its child is seen.
                        drop(LAUNCH.lock());
                        stop_everything();
                        clean_scratch();
                        std::process::exit(STOPPED_EXIT);
                    }
                });
            })
            .map_err(|e| format!("fast-gate could not catch SIGINT and SIGTERM: {e}"));
    });
    result
}

/// Never returns once a signal has arrived. The signal's thread kills the run's processes, so the
/// run's own thread sees its children end and would report them as failures and exit with their
/// code; it waits here instead, and the signal's thread ends the process with exit 130.
pub fn hold_if_stopping() {
    while STOPPING.load(Ordering::SeqCst) {
        std::thread::park();
    }
}

/// The children fast-gate started and has not reaped, by process ID, each the leader of its own
/// group. An unreaped child keeps its ID, so its group can be killed by that ID with no chance of
/// hitting another process, even when the process table cannot be read.
static SCRATCH: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn own_scratch(path: &std::path::Path) {
    let mut owned = SCRATCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *owned = Some(path.to_owned());
}

fn clean_scratch() {
    let owned = SCRATCH
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(path) = owned.as_ref()
        && let Err(e) = std::fs::remove_dir_all(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("fast-gate: private scratch could not be removed: {e}");
    }
}

static CHILDREN: Mutex<BTreeSet<i32>> = Mutex::new(BTreeSet::new());

/// Starts a child with `start`, unless a stop has begun: then the thread waits here for the signal's
/// thread to end the process, and starts nothing. The child is known from the moment it starts,
/// so a stop that follows kills its group.
pub fn launch(start: impl FnOnce() -> std::io::Result<Child>) -> std::io::Result<Child> {
    let held = LAUNCH.lock();
    if STOPPING.load(Ordering::SeqCst) {
        drop(held);
        hold_if_stopping();
    }
    let child = start()?;
    with_children(|c| {
        c.insert(child.id() as i32);
    });
    Ok(child)
}

/// The children started and not yet reaped.
pub fn children() -> BTreeSet<i32> {
    let mut all = BTreeSet::new();
    with_children(|c| all.clone_from(c));
    all
}

/// Signals process groups while their unreaped leaders still own the IDs.
pub fn kill_groups() {
    with_children(|children| {
        for group in children.iter() {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(*group),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    });
}

/// Reaps a known leader. Signalling its group and releasing the PID share the same lock.
pub fn reap(mut child: Child) -> Result<(), String> {
    let pid = child.id() as i32;
    let mut result = Ok(());
    with_children(|children| {
        let status = match child.try_wait() {
            Ok(Some(status)) => Ok(status),
            Ok(None) => child.kill().and_then(|()| child.wait()),
            Err(e) => Err(e),
        };
        match status {
            Ok(_) => {
                children.remove(&pid);
            }
            Err(e) => result = Err(format!("child {pid} could not be reaped: {e}")),
        }
    });
    result
}

fn with_children(f: impl FnOnce(&mut BTreeSet<i32>)) {
    match CHILDREN.lock() {
        Ok(mut c) => f(&mut c),
        Err(poisoned) => f(&mut poisoned.into_inner()),
    }
}

/// Records the run's slice, or that the run has none and its trees are found through `/proc`.
pub fn own(slice: Option<&scope::RunSlice>) {
    if let Ok(mut o) = OWNED.lock() {
        o.slice = slice.map(|s| (s.name.clone(), s.dir.clone()));
        o.unguarded = slice.is_none();
    }
}

/// Forgets the run's slice once it has stopped.
pub fn release() {
    if let Ok(mut o) = OWNED.lock() {
        *o = Owned::default();
    }
}

/// Kills every process of the run: every group of a child it started, first, because no failed
/// read can hide those, then the slice or, with the guard off, every descendant, pass after pass
/// until none is seen or the deadline passes.
fn stop_everything() {
    kill_groups();
    let o = match OWNED.lock() {
        Ok(o) => (o.slice.clone(), o.unguarded),
        Err(poisoned) => {
            let o = poisoned.into_inner();
            (o.slice.clone(), o.unguarded)
        }
    };
    let ended = match o {
        (Some((name, dir)), _) => scope::stop_named(&name, &dir),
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
    };
    match ended {
        Ok(()) => eprintln!("fast-gate: stopped by a signal; every process of the run ended"),
        Err(why) => eprintln!(
            "fast-gate: stopped by a signal, but it could not see every process of the run end: {why}"
        ),
    }
}
