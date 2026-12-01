//! Memory pressure evidence for the queue and its read-only status.

mod cadence;
mod census;
mod files;
mod freshness;
mod runtime;
mod sample;
#[cfg(test)]
mod tests;
mod trend;

use crate::bounded_io::MonotonicDeadline;
use crate::model::{Registration, boot_ms};
use crate::schedule::Reason;
use crate::store::{Store, boot_id};
use fast_gate_home::{Area, Home, flock::FileLock, regular};
pub use freshness::{Freshness, WriteFailure};
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use trend::PERIOD_MS;
pub use trend::{Phase, Stall};

const FILE: &str = "pressure-v1.jsonl";
const CHECKPOINT: &str = "checkpoint.json";
const OVERVIEW: &str = "overview.jsonl";
const EPISODE: &str = "episode.jsonl";
const LOCK: &str = "pressure-recorder.lock";
const READER_WINDOW: Duration = Duration::from_millis(75);
/// Observe pressure until the recorded traces can calibrate an admission policy.
const START_HOLDS_ENABLED: bool = false;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantMemory {
    pub run: String,
    pub registration: u64,
    /// Null while the grant has no verified slice or its counter cannot be read.
    pub memory_current: Option<u64>,
}

pub(crate) struct GrantProbe {
    pub(crate) registration: Registration,
    pub(crate) parent: Option<Registration>,
    pub(crate) pin: Option<rustix::fd::OwnedFd>,
}

impl GrantProbe {
    fn sample(&self) -> GrantMemory {
        let memory_current = self.pin.as_ref().and_then(|pin| {
            let raw = crate::bounded_io::text_at(pin, Path::new("memory.current")).ok()?;
            if fast_gate_process::cgroup::unlink::read_unlinked(pin).ok()? {
                return None;
            }
            crate::machine::parse::count(&raw)
        });
        GrantMemory {
            run: self.registration.run.to_string(),
            registration: self.registration.seq,
            memory_current,
        }
    }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_tick_ms: Option<u64>,
}

impl Sample {
    fn compact(&self) -> Self {
        Self {
            boot: self.boot.clone(),
            at_ms: self.at_ms,
            tick_ms: self.tick_ms,
            memory_available: self.memory_available,
            stall: self.stall,
            trend: self.trend,
            grants: Vec::new(),
            grants_complete: false,
            outside: Vec::new(),
            outside_complete: false,
            outside_tick_ms: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trace {
    pub samples: Vec<Sample>,
    pub incomplete_tail: bool,
    /// Malformed complete rows skipped across the recorder's files.
    #[serde(default)]
    pub skipped_rows: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub freshness: Option<Freshness>,
}

/// A bounded history. Reading never opens the queue, takes a lock or creates a file.
pub fn read(home: &Path) -> io::Result<Option<Trace>> {
    let mut trace = files::history(&history_path(home), files::ARCHIVE_BYTES)?;
    let runtime = (!cfg!(test) && !Store::uses_private_fixture())
        .then(|| runtime::directory(false).ok().flatten())
        .flatten();
    let checkpoint = if let Some(dir) = runtime {
        let overview = files::history(&dir.join(OVERVIEW), files::OVERVIEW_BYTES)?;
        let episode = files::history(&dir.join(EPISODE), files::EPISODE_BYTES)?;
        trace = merge([episode, overview, trace]);
        sample::Checkpoint::read(&dir)
    } else {
        None
    };
    if checkpoint.is_some() {
        trace.get_or_insert_with(Trace::default);
    }
    if let Some(trace) = &mut trace
        && let Ok(boot) = boot_id()
    {
        trace.freshness = Some(freshness::measure(
            &trace.samples,
            checkpoint,
            boot,
            boot_ms(),
        ));
    }
    Ok(trace)
}

fn merge(parts: [Option<Trace>; 3]) -> Option<Trace> {
    let mut parts = parts.into_iter().flatten();
    let mut trace = parts.next()?;
    for next in parts {
        trace.incomplete_tail |= next.incomplete_tail;
        trace.skipped_rows += next.skipped_rows;
        trace.samples.extend(next.samples);
    }
    trace
        .samples
        .sort_by(|a, b| (a.at_ms, &a.boot, a.tick_ms).cmp(&(b.at_ms, &b.boot, b.tick_ms)));
    trace
        .samples
        .dedup_by(|a, b| (a.at_ms, &a.boot, a.tick_ms) == (b.at_ms, &b.boot, b.tick_ms));
    Some(trace)
}

fn history_path(home: &Path) -> PathBuf {
    Area::Queue.path(home).join(FILE)
}

#[cfg(test)]
pub(crate) fn test_signal(store: &Store, available: u64, phase: Phase) {
    let signal = trend::Signal::fixture(
        boot_id().unwrap(),
        trend::Reading {
            tick_ms: boot_ms(),
            available: Some(available),
            totals: Some((0, 0)),
        },
        phase,
    );
    let checkpoint = sample::Checkpoint::with_signal(signal);
    files::replace(
        &store.shared_root().join(CHECKPOINT),
        &serde_json::to_vec(&checkpoint).unwrap(),
    )
    .unwrap();
}

impl Store {
    pub(crate) fn pressure_hold(&self, available: u64, reserve: u64) -> Option<Reason> {
        if !trend::near_reserve(available, reserve) {
            return None;
        }
        let path = self.pressure_signal_path(cfg!(test))?;
        let boot = boot_id().ok()?;
        let deadline = MonotonicDeadline::after(Duration::from_millis(20))?;
        let signal = crate::bounded_io::read_before(deadline, move || {
            Ok(regular::read(&path, files::SIGNAL_BYTES).ok().flatten())
        })
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<sample::Checkpoint>(&bytes).ok())?
        .signal?;
        signal
            .hold(boot, boot_ms(), available, reserve)
            .then_some(Reason::MemoryTrend { available, reserve })
    }

    fn pressure_signal_path(&self, fixture: bool) -> Option<PathBuf> {
        if fixture {
            Some(self.shared_root().join(CHECKPOINT))
        } else if START_HOLDS_ENABLED {
            Some(runtime::directory(false).ok()??.join(CHECKPOINT))
        } else {
            None
        }
    }
}

/// Only a foreground queue exec or top-level run calls this. The returned guard keeps its
/// recorder candidate alive for that command, outside the queue's job cgroups.
pub fn record(queue: &crate::Queue, home: &Home) -> Option<Arc<()>> {
    if cfg!(test) || Store::uses_private_fixture() || std::env::var_os(crate::LEASE_ENV).is_some() {
        return None;
    }
    let cutoff = MonotonicDeadline::after(READER_WINDOW)?;
    let (cgroup, boot) = crate::bounded_io::pressure_before(cutoff, || {
        Ok(crate::machine::cgroup::own().ok().zip(boot_id().ok()))
    })
    .ok()??;
    if !outside_managed(&cgroup) {
        return None;
    }
    let dir = runtime::directory(true).ok()??;
    let active = Arc::new(());
    let alive = Arc::downgrade(&active);
    let archive = history_path(home.root());
    let store = queue.store.clone();
    let limits = queue.limits;
    std::thread::Builder::new()
        .name("fast-gate-pressure".into())
        .spawn(move || sample_while(store, limits, boot, &dir, &archive, &alive))
        .ok()?;
    Some(active)
}

fn outside_managed(cgroup: &Path) -> bool {
    !cgroup.ancestors().any(census::owned)
}

fn sample_while(
    store: Store,
    limits: crate::Limits,
    boot: &str,
    dir: &Path,
    archive: &Path,
    alive: &Weak<()>,
) {
    let lock_path = dir.join(LOCK);
    let mut leader = None;
    let mut sampler = None;
    let period = Duration::from_millis(PERIOD_MS);
    while alive.strong_count() > 0 {
        let began = Instant::now();
        if leader.is_none() {
            leader = files::writable(&lock_path, false)
                .ok()
                .and_then(|file| FileLock::try_exclusive(file).ok());
            if leader.is_some() {
                sampler = Some(sample::Sampler::resume(dir, boot, boot_ms()));
            }
        }
        if let Some(sampler) = &mut sampler {
            sampler.sample(&store, limits, boot, dir, archive);
        }
        std::thread::sleep(period.saturating_sub(began.elapsed()));
    }
}
