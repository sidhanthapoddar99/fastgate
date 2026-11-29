//! What a run owns, for stopping it when fast-gate is told to stop. Ctrl-C, a parent's timeout or a
//! hang-up ends fast-gate alone unless it acts: its children run in groups and cgroups of their
//! own, so they would keep building and testing at full width and hold the build folder's lock.
//!
//! On SIGINT, SIGTERM or SIGHUP, fast-gate kills every process of the run, stops the run's slice,
//! and exits 130, the shell's code for a run stopped by a signal.

use super::scope;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use signal_hook::iterator::Signals;
use std::path::PathBuf;
use std::sync::{Mutex, Once};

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
                        stop_everything();
                        std::process::exit(STOPPED_EXIT);
                    }
                });
            })
            .map_err(|e| format!("fast-gate could not catch SIGINT and SIGTERM: {e}"));
    });
    result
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

fn stop_everything() {
    let o = OWNED.lock().map(|o| (o.slice.clone(), o.unguarded));
    match o {
        Ok((Some((name, dir)), _)) => scope::stop_named(&name, &dir),
        Ok((None, true)) => {
            let _ = super::tree::kill_all();
        }
        _ => {}
    }
    eprintln!("fast-gate: stopped by a signal; every process of the run was killed");
}
