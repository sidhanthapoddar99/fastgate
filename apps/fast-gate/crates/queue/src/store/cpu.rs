//! The CPU sampler. Admission needs the CPU work outside fast-gate as a rate over the last few
//! seconds: the one-minute load average lags, and a reserve read from it can be overcommitted for
//! a minute. So every admission reads `/proc/stat` and each running lease's cgroup CPU time, keeps
//! the reading in a short ring in `cpu.json`, and measures against the newest reading at least a
//! second old. With none old enough, it measures a fresh quarter second.

use super::{Admission, Store, io};
use crate::machine::{self, CpuTicks};
use crate::model::now_ms;
use crate::schedule::Live;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::Duration;

const FILE: &str = "cpu.json";
/// A window at least this long gives a steady rate.
const WINDOW_MS: u64 = 1_000;
/// The shortest window used at all.
const MIN_MS: u64 = 200;
/// The fresh window measured when the ring holds nothing old enough.
const FRESH_MS: u64 = 250;
/// Readings older than this are dropped.
const KEEP_MS: u64 = 10_000;
/// A new reading joins the ring only this long after the newest one.
const EVERY_MS: u64 = 250;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Reading {
    at_ms: u64,
    ticks: CpuTicks,
    /// Each sampled lease's cgroup CPU time, in microseconds, by run ID.
    runs: BTreeMap<String, u64>,
}

/// The ring. It is a cache of measurements, not a record of anyone's room, so one that cannot be
/// read is replaced, at the cost of one fresh window.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Ring {
    format: u32,
    readings: Vec<Reading>,
}

impl Store {
    /// Measures the CPU over the last window: sets each lease's `cpu_threads`, and returns the
    /// threads the whole machine kept busy.
    pub fn sample_cpu(&self, _: &Admission, leases: &mut [Live]) -> fast_gate_diag::Result<f64> {
        let mut ring = self.read_ring();
        let mut now = reading(leases)?;
        let reference = match pick(&ring.readings, now.at_ms) {
            Some(r) => r.clone(),
            None => {
                let first = now;
                std::thread::sleep(Duration::from_millis(FRESH_MS));
                self.refresh(leases);
                now = reading(leases)?;
                ring.readings.push(first.clone());
                first
            }
        };
        let busy = rates(&reference, &now, leases);
        keep(&mut ring, now);
        self.write_ring(&ring)?;
        Ok(busy)
    }

    /// Reads each lease's cgroup CPU time again.
    fn refresh(&self, leases: &mut [Live]) {
        for l in leases {
            l.cpu_usec = l
                .slice
                .as_deref()
                .and_then(machine::usage)
                .and_then(|u| u.cpu_usec);
        }
    }

    /// The readings kept, read without following a link or blocking, and bounded. A file that cannot
    /// be read gives no reading, so a fresh window is measured.
    fn read_ring(&self) -> Ring {
        super::open::read_small(&self.root.join(FILE))
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice::<Ring>(&b).ok())
            .filter(|r| r.format == crate::model::FORMAT)
            .unwrap_or_default()
    }

    fn write_ring(&self, ring: &Ring) -> fast_gate_diag::Result<()> {
        let path = self.root.join(FILE);
        let tmp = self.root.join(format!(".{FILE}.{}", std::process::id()));
        let ring = Ring {
            format: crate::model::FORMAT,
            readings: ring.readings.clone(),
        };
        let bytes = serde_json::to_vec(&ring)
            .map_err(|e| io(&path, "written", &std::io::Error::other(e.to_string())))?;
        std::fs::write(&tmp, bytes).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }
}

fn reading(leases: &[Live]) -> fast_gate_diag::Result<Reading> {
    let runs = leases
        .iter()
        .filter_map(|l| Some((l.lease.run().to_string(), l.cpu_usec?)))
        .collect();
    Ok(Reading {
        at_ms: now_ms(),
        ticks: machine::cpu_ticks()?,
        runs,
    })
}

/// The newest reading at least a window old, else the oldest at least the shortest window old.
fn pick(readings: &[Reading], now_ms: u64) -> Option<&Reading> {
    let age = |r: &Reading| now_ms.saturating_sub(r.at_ms);
    let fresh = |r: &&Reading| age(r) <= KEEP_MS;
    readings
        .iter()
        .filter(fresh)
        .filter(|r| age(r) >= WINDOW_MS)
        .max_by_key(|r| r.at_ms)
        .or_else(|| {
            readings
                .iter()
                .filter(fresh)
                .filter(|r| age(r) >= MIN_MS)
                .min_by_key(|r| r.at_ms)
        })
}

/// The machine's busy threads between two readings, and each lease's own, set on the lease. A
/// lease granted after the first reading started from zero; one granted before it but missing
/// from it has no rate, and its grant stands in.
fn rates(from: &Reading, to: &Reading, leases: &mut [Live]) -> f64 {
    let ticks = to.ticks.total.saturating_sub(from.ticks.total);
    let busy = to.ticks.busy.saturating_sub(from.ticks.busy);
    let window_usec = to.at_ms.saturating_sub(from.at_ms).max(1) as f64 * 1000.0;
    for l in leases {
        let base = match from.runs.get(l.lease.run().as_str()) {
            Some(u) => Some(*u),
            None => (l.lease.grant.at_ms >= from.at_ms).then_some(0),
        };
        l.cpu_threads = l
            .cpu_usec
            .zip(base)
            .map(|(now, then)| now.saturating_sub(then) as f64 / window_usec);
    }
    if ticks == 0 {
        // No time between the readings tells nothing of the load, so every CPU counts as busy.
        return f64::from(to.ticks.cpus);
    }
    busy as f64 / ticks as f64 * f64::from(to.ticks.cpus)
}

/// Adds `now` to the ring when the newest reading is old enough, and drops old ones.
fn keep(ring: &mut Ring, now: Reading) {
    let newest = ring.readings.iter().map(|r| r.at_ms).max().unwrap_or(0);
    let at = now.at_ms;
    if at.saturating_sub(newest) >= EVERY_MS {
        ring.readings.push(now);
    }
    ring.readings
        .retain(|r| at.saturating_sub(r.at_ms) <= KEEP_MS);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64, busy: u64, total: u64) -> Reading {
        Reading {
            at_ms: ms,
            ticks: CpuTicks {
                busy,
                total,
                cpus: 32,
            },
            runs: BTreeMap::new(),
        }
    }

    #[test]
    fn the_newest_reading_a_window_old_is_the_reference() {
        let ring = [at(1_000, 0, 0), at(9_000, 0, 0), at(9_800, 0, 0)];
        assert_eq!(pick(&ring, 10_000).map(|r| r.at_ms), Some(9_000));
        assert_eq!(pick(&ring[2..], 10_000).map(|r| r.at_ms), Some(9_800));
        assert!(pick(&ring[2..], 9_900).is_none(), "100 ms is too short");
        assert!(pick(&ring[..1], 20_000).is_none(), "19 s is too old");
    }

    #[test]
    fn busy_threads_are_the_busy_share_of_every_cpu() {
        let busy = rates(&at(0, 1_000, 10_000), &at(1_000, 1_800, 13_200), &mut []);
        assert!((busy - 8.0).abs() < 1e-9, "{busy}");
    }

    #[test]
    fn the_ring_keeps_ten_seconds_of_readings_a_quarter_second_apart() {
        let mut ring = Ring::default();
        for ms in [0, 100, 300, 11_000] {
            keep(&mut ring, at(ms, 0, 0));
        }
        let kept: Vec<u64> = ring.readings.iter().map(|r| r.at_ms).collect();
        assert_eq!(kept, vec![11_000]);
    }
}
