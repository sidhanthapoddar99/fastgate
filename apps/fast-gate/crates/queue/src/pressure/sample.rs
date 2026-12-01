use super::cadence::{Cadence, Due, grants_due, near_recording_band};
use super::trend::{Reading, Signal, Trend};
use super::{
    CHECKPOINT, EPISODE, OVERVIEW, OutsideMemory, Phase, Sample, Stall, WriteFailure, census, files,
};
use crate::Limits;
use crate::bounded_io::{self, MonotonicDeadline};
use crate::machine::{MEMINFO, MEMORY_PSI, parse};
use crate::model::{boot_ms, now_ms};
use crate::store::Store;
use fast_gate_home::regular;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Sampler {
    trend: Trend,
    checkpoint: Checkpoint,
    has_delta: bool,
    grants: GrantCache,
    outside: Option<Outside>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Checkpoint {
    pub(super) boot: String,
    pub(super) tick_ms: u64,
    cadence: Cadence,
    pub(super) signal: Option<Signal>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) last_write_error: Option<WriteFailure>,
}

impl Checkpoint {
    pub(super) fn read(dir: &Path) -> Option<Self> {
        let bytes = regular::read(&dir.join(CHECKPOINT), files::SIGNAL_BYTES)
            .ok()
            .flatten()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn publish(&self, dir: &Path) -> std::io::Result<()> {
        files::replace(&dir.join(CHECKPOINT), &serde_json::to_vec(self)?)
    }

    #[cfg(test)]
    pub(super) fn with_signal(signal: Signal) -> Self {
        Self {
            boot: signal.boot.clone(),
            tick_ms: signal.reading.tick_ms,
            signal: Some(signal),
            ..Self::default()
        }
    }
}

struct Outside {
    at: u64,
    groups: Vec<OutsideMemory>,
    complete: bool,
}

#[derive(Default)]
struct GrantCache {
    at: Option<u64>,
    pins: Vec<super::GrantProbe>,
    complete: bool,
}

impl Sampler {
    pub(super) fn resume(dir: &Path, boot: &str, tick: u64) -> Self {
        let checkpoint = Checkpoint::read(dir)
            .filter(|checkpoint| checkpoint.boot == boot && checkpoint.tick_ms <= tick);
        Self::from_checkpoint(boot, tick, checkpoint.unwrap_or_default())
    }

    fn from_checkpoint(boot: &str, tick: u64, mut checkpoint: Checkpoint) -> Self {
        let trend = Trend::seed(boot, tick, checkpoint.signal.as_ref());
        checkpoint.boot = boot.into();
        Self {
            trend,
            checkpoint,
            ..Self::default()
        }
    }

    pub(super) fn sample(
        &mut self,
        store: &Store,
        limits: Limits,
        boot: &str,
        dir: &Path,
        archive: &Path,
    ) {
        let at_ms = now_ms();
        let (reading, stall, phase, due) = self.tick(limits, boot);
        // Stamp the cadence before optional work. A successor cannot duplicate the walk
        // or the archive write if this leader exits during either operation.
        if let Err(error) = self.checkpoint.publish(dir) {
            self.checkpoint.last_write_error =
                Some(WriteFailure::new(CHECKPOINT, reading.tick_ms, &error));
            return;
        }
        if !due.record_sample() {
            return;
        }
        let mut row = Sample {
            boot: boot.into(),
            at_ms,
            tick_ms: reading.tick_ms,
            memory_available: reading.available,
            stall,
            trend: phase,
            grants: Vec::new(),
            grants_complete: false,
            outside: Vec::new(),
            outside_complete: false,
            outside_tick_ms: None,
        };
        self.capture(store, &mut row, due.census);
        if let Some(failure) = write_row(dir, archive, &row, due) {
            self.checkpoint.last_write_error = Some(failure);
            let _ = self.checkpoint.publish(dir);
        }
    }

    fn tick(&mut self, limits: Limits, boot: &str) -> (Reading, Option<Stall>, Phase, Due) {
        let (reading, total) = read_host(boot_ms());
        let (stall, phase) = self.observe(boot, reading);
        let nearby = reading
            .available
            .zip(total)
            .is_some_and(|(available, total)| {
                let reserve = limits
                    .reserve_bytes(total)
                    .max(limits.memory_floor.of(total));
                near_recording_band(available, reserve)
            });
        let due = self
            .checkpoint
            .cadence
            .tick(reading.tick_ms, nearby, phase != Phase::Clear);
        (reading, stall, phase, due)
    }

    fn observe(&mut self, boot: &str, reading: Reading) -> (Option<Stall>, Phase) {
        let (stall, phase) = self.trend.sample(reading);
        self.has_delta |= stall.is_some();
        self.checkpoint.tick_ms = reading.tick_ms;
        // The previous signal stays at its original time until this leader measures a delta.
        if self.has_delta {
            self.checkpoint.signal = self.trend.signal(boot);
        }
        (stall, phase)
    }

    fn capture(&mut self, store: &Store, row: &mut Sample, census_now: bool) {
        self.grants.refresh(store, row.tick_ms);
        let (grants, covers_census) = self.grants.sample();
        row.grants = grants;
        row.grants_complete = self.grants.complete;
        if !covers_census {
            self.outside = None;
        } else if census_now {
            let (groups, complete) = census::read(Instant::now() + Duration::from_millis(100));
            self.outside = Some(Outside {
                at: boot_ms(),
                groups,
                complete,
            });
        }
        if let Some(outside) = &self.outside {
            row.outside.clone_from(&outside.groups);
            row.outside_complete = outside.complete;
            row.outside_tick_ms = Some(outside.at);
        }
    }
}

impl GrantCache {
    fn refresh(&mut self, store: &Store, tick: u64) {
        if grants_due(self.at, tick) {
            self.at = Some(tick);
            let cutoff = MonotonicDeadline::after(super::READER_WINDOW)
                .expect("grant read window fits");
            let store = store.clone();
            (self.pins, self.complete) = bounded_io::pressure_before(cutoff, move || {
                store
                    .pressure_grant_pins()
                    .map_err(|fault| std::io::Error::other(fault.cause))
            })
            .unwrap_or_default();
        }
    }

    fn sample(&self) -> (Vec<super::GrantMemory>, bool) {
        // Parents precede their allocations. Only a measured slice or a proved ancestor
        // keeps a grant's memory out of the outside census.
        let mut covered = BTreeSet::new();
        let rows = self
            .pins
            .iter()
            .map(|probe| {
                let row = probe.sample();
                if row.memory_current.is_some()
                    || probe.parent.as_ref().is_some_and(|id| covered.contains(id))
                {
                    covered.insert(&probe.registration);
                }
                row
            })
            .collect();
        (rows, self.complete && covered.len() == self.pins.len())
    }
}

fn write_row(dir: &Path, archive: &Path, row: &Sample, due: Due) -> Option<WriteFailure> {
    let mut failure = None;
    let mut write = |path: &Path, name, bytes| {
        if let Err(error) = files::append(path, row, bytes) {
            failure = Some(WriteFailure::new(name, row.tick_ms, &error));
        }
    };
    if due.overview {
        write(&dir.join(OVERVIEW), OVERVIEW, files::OVERVIEW_BYTES);
    }
    if due.episode {
        write(&dir.join(EPISODE), EPISODE, files::EPISODE_BYTES);
    }
    if due.archive {
        write(archive, super::FILE, files::ARCHIVE_BYTES);
    }
    failure
}

fn read_host(tick_ms: u64) -> (Reading, Option<u64>) {
    let deadline =
        MonotonicDeadline::after(Duration::from_millis(25)).expect("host read window fits");
    bounded_io::within_cutoff(Some(deadline), || {
        let meminfo = bounded_io::text_now(Path::new(MEMINFO)).ok();
        let totals = bounded_io::text_now(Path::new(MEMORY_PSI))
            .ok()
            .and_then(|text| {
                Some((
                    parse::pressure_total(&text, "some")?,
                    parse::pressure_total(&text, "full")?,
                ))
            });
        (
            Reading {
                tick_ms,
                available: meminfo
                    .as_deref()
                    .and_then(|text| parse::meminfo(text, "MemAvailable")),
                totals,
            },
            meminfo
                .as_deref()
                .and_then(|text| parse::meminfo(text, "MemTotal")),
        )
    })
}

#[cfg(test)]
mod tests;
