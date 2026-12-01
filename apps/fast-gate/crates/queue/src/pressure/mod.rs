//! Memory pressure evidence for the queue and its read-only status.

mod census;
mod files;
mod sample;
#[cfg(test)]
mod tests;
mod trend;

use crate::bounded_io::MonotonicDeadline;
use crate::model::boot_ms;
use crate::schedule::Reason;
use crate::store::{Store, boot_id};
use fast_gate_home::{Area, flock::FileLock, regular};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use trend::{PERIOD_MS, Signal};
pub use trend::{Phase, Stall};

const FILE: &str = "pressure-v1.jsonl";
const SIGNAL: &str = "pressure-v1.signal";
const LOCK: &str = "pressure-recorder.lock";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantMemory {
    pub run: String,
    pub registration: u64,
    /// Null while the grant has no verified slice or its counter cannot be read.
    pub memory_current: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutsideMemory {
    pub cgroup: String,
    pub memory_current: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sample {
    pub boot: String,
    pub at_ms: u64,
    pub tick_ms: u64,
    pub memory_available: Option<u64>,
    pub stall: Option<Stall>,
    pub trend: Phase,
    pub grants: Vec<GrantMemory>,
    pub grants_complete: bool,
    pub outside: Vec<OutsideMemory>,
    pub outside_complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    pub samples: Vec<Sample>,
    pub incomplete_tail: bool,
}

/// A bounded history. Reading never opens the queue, takes a lock or creates a file.
pub fn read(home: &Path) -> io::Result<Option<Trace>> {
    files::history(&history_path(home))
}

fn history_path(home: &Path) -> PathBuf {
    Area::Queue.path(home).join(FILE)
}

#[cfg(test)]
pub(crate) fn test_signal(store: &Store, available: u64, phase: Phase) {
    let signal = Signal {
        boot: boot_id().unwrap().into(),
        tick_ms: boot_ms(),
        available: Some(available),
        phase,
    };
    files::replace(
        &store.shared_root().join(SIGNAL),
        &serde_json::to_vec(&signal).unwrap(),
    )
    .unwrap();
}

impl Store {
    pub(crate) fn pressure_hold(&self, available: u64, reserve: u64) -> Option<Reason> {
        if !trend::near_reserve(available, reserve) {
            return None;
        }
        let boot = boot_id().ok()?;
        let path = self.shared_root().join(SIGNAL);
        let deadline = MonotonicDeadline::after(Duration::from_millis(20))?;
        let signal = crate::bounded_io::read_before(deadline, move || {
            Ok(regular::read(&path, files::SIGNAL_BYTES).ok().flatten())
        })
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Signal>(&bytes).ok())?;
        signal
            .hold(boot, boot_ms(), available, reserve)
            .then_some(Reason::MemoryTrend { available, reserve })
    }
}

/// A write-capable queue handle keeps this session alive. All sessions for the account compete
/// for one nonblocking recorder lock, independent of the admission lock.
pub(crate) fn start(store: Store, home: &Path) -> Option<Arc<()>> {
    let active = Arc::new(());
    let alive = Arc::downgrade(&active);
    let history = history_path(home);
    std::thread::Builder::new()
        .name("fast-gate-pressure".into())
        .spawn(move || sample_while(store, &history, &alive))
        .ok()?;
    Some(active)
}

fn sample_while(store: Store, history: &Path, alive: &Weak<()>) {
    let Ok(boot) = boot_id() else { return };
    let lock_path = store.shared_root().join(LOCK);
    let signal_path = store.shared_root().join(SIGNAL);
    let mut leader = None;
    let mut sampler = sample::Sampler::default();
    let period = Duration::from_millis(PERIOD_MS);
    while alive.strong_count() > 0 {
        let began = Instant::now();
        if leader.is_none() {
            leader = files::writable(&lock_path, false)
                .ok()
                .and_then(|file| FileLock::try_exclusive(file).ok());
        }
        if leader.is_some() {
            sampler.sample(&store, boot, history, &signal_path);
        }
        std::thread::sleep(period.saturating_sub(began.elapsed()));
    }
}
