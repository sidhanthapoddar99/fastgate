//! Advisory CTL timings and lookup outcomes. Only a verified receipt can credit a pass.

use super::{Results, feed, hex, recipe, regular};
use crate::maintenance::with_ordinary;
use fast_gate_home::atomic;
use fast_gate_home::flock::FileLock;
use rustix::fs::FlockOperation;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{ffi::OsString, io, path::Path, path::PathBuf};

const WINDOW: usize = 6;
const SKIPS_BEFORE_PROBE: usize = 5;
const TRACE_STARTUP_MS: u128 = 40;
const MAX_HISTORY_BYTES: usize = 2048;

#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum TraceObservation {
    Hit,
    Sampled { millis: u64 },
    Traced { millis: u64, stored: bool },
    Native { millis: u64 },
}

#[derive(Debug, Eq, PartialEq)]
pub enum TraceDecision {
    Trace,
    Probe,
    Native(&'static str),
}

pub struct TraceHistory {
    path: PathBuf,
}

impl Results {
    /// History survives relinks. Filtered runs get their own history.
    pub fn trace_history(&self, root: &Path, target: &str, args: &[OsString]) -> TraceHistory {
        let mut hash = Sha256::new();
        feed(&mut hash, b"target", target.as_bytes());
        for arg in args {
            recipe::value(&mut hash, b"argument", arg, root);
        }
        let id = hex(&self.keys.for_result(&hash.finalize().into()));
        TraceHistory {
            path: self.folder.join(format!("trace-history-{id}.json")),
        }
    }
}

impl TraceHistory {
    pub fn on_miss(&self) -> TraceDecision {
        decide(&read(&self.path))
    }

    /// Dropping a timing sample on contention keeps history off the verdict's critical path.
    pub fn observe(&self, observation: TraceObservation) {
        let _ = with_ordinary(
            &self.path,
            FlockOperation::NonBlockingLockExclusive,
            |path| -> io::Result<()> {
                let _legacy = legacy_trace_lock(path)?;
                let mut entries = read(path);
                if entries.len() == WINDOW {
                    entries.remove(0);
                }
                entries.push(observation);
                let bytes = serde_json::to_vec(&entries)?;
                let _ = atomic::write(path, &bytes).map_err(io::Error::other)?;
                Ok(())
            },
        );
    }
}

fn read(path: &Path) -> Vec<TraceObservation> {
    regular::read(path, MAX_HISTORY_BYTES)
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<Vec<_>>(&bytes).ok())
        .filter(|entries| entries.len() <= WINDOW)
        .unwrap_or_default()
}

/// Older versions still take a sidecar flock for this history entry.
pub(crate) fn legacy_trace_lock(path: &Path) -> io::Result<Option<FileLock>> {
    regular::open(&path.with_extension("lock"))
        .map_err(|error| {
            io::Error::other(format!("trace history lock could not be read: {error:?}"))
        })?
        .map(|file| {
            FileLock::try_exclusive(file).map_err(|error| match error {
                std::fs::TryLockError::WouldBlock => io::ErrorKind::WouldBlock.into(),
                std::fs::TryLockError::Error(error) => error,
            })
        })
        .transpose()
}

fn decide(history: &[TraceObservation]) -> TraceDecision {
    use TraceObservation::{Hit, Native, Sampled, Traced};
    let Some(last_trace) = history
        .iter()
        .rposition(|entry| matches!(entry, Traced { .. }))
    else {
        return TraceDecision::Trace;
    };
    let skips = history[last_trace + 1..]
        .iter()
        .filter(|entry| matches!(entry, Native { .. }))
        .count();
    if skips >= SKIPS_BEFORE_PROBE {
        return TraceDecision::Probe;
    }
    if matches!(history, [Traced { stored: true, .. }]) {
        return TraceDecision::Trace;
    }
    let hits = history.iter().filter(|entry| matches!(entry, Hit)).count();
    let misses = history
        .iter()
        .filter(|entry| matches!(entry, Traced { .. } | Native { .. }))
        .count();
    let trace = mean(history, |entry| match entry {
        Traced { millis, .. } => Some(millis),
        _ => None,
    })
    .expect("a trace was found above");
    let native = mean(history, |entry| match entry {
        Native { millis } | Sampled { millis } => Some(millis),
        _ => None,
    });
    if pays(hits, misses, trace, native) {
        TraceDecision::Trace
    } else if hits == 0 && matches!(history[last_trace], Traced { stored: false, .. }) {
        TraceDecision::Native("the last trace saved no verified pass and recent lookups missed")
    } else {
        TraceDecision::Native("the expected hit savings do not cover the expected trace cost")
    }
}

fn mean(
    history: &[TraceObservation],
    time: impl Fn(TraceObservation) -> Option<u64>,
) -> Option<u128> {
    let (sum, count) = history
        .iter()
        .copied()
        .filter_map(time)
        .fold((0, 0), |(sum, count), millis| {
            (sum + u128::from(millis), count + 1)
        });
    (count > 0).then(|| sum / count)
}

fn pays(hits: usize, misses: usize, traced_ms: u128, native_ms: Option<u128>) -> bool {
    // Until a native wall time is measured, charge a quarter of traced wall to tracing.
    let native_ms = native_ms.unwrap_or(traced_ms.saturating_sub(traced_ms / 4));
    let overhead_ms = traced_ms.saturating_sub(native_ms).max(TRACE_STARTUP_MS);
    // Both probabilities have the same denominator, so compare the numerators.
    hits as u128 * native_ms > misses as u128 * overhead_ms
}

#[cfg(test)]
mod tests;
