//! The CPU sampler. Admission needs the CPU work outside fast-gate as a rate over the last few
//! seconds: the one-minute load average lags, and a reserve read from it can be overcommitted for
//! a minute. So every admission reads `/proc/stat` and each running lease's cgroup CPU time, keeps
//! the reading in a short ring in `cpu.json`, and measures against the newest reading at least a
//! second old. With none old enough, it measures a fresh quarter second.

use super::{Admission, Store, io};
use crate::machine::{self, CpuTicks};
use crate::model::boot_ms;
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
    boot_ms: u64,
    ticks: CpuTicks,
    /// Each sampled lease's cgroup CPU time, by registration, in microseconds.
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
        let reference = match pick(&ring.readings, now.boot_ms) {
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

fn registration_key(l: &Live) -> String {
    format!("{}+{}", l.lease.run(), l.lease.ticket.seq)
}

fn reading(leases: &[Live]) -> fast_gate_diag::Result<Reading> {
    let runs = leases
        .iter()
        .filter_map(|l| Some((registration_key(l), l.cpu_usec?)))
        .collect();
    Ok(Reading {
        boot_ms: boot_ms(),
        ticks: machine::cpu_ticks()?,
        runs,
    })
}

/// The newest reading at least a window old, else the oldest at least the shortest window old.
fn pick(readings: &[Reading], boot_ms: u64) -> Option<&Reading> {
    let age = |r: &Reading| boot_ms.checked_sub(r.boot_ms).unwrap_or(u64::MAX);
    let fresh = |r: &&Reading| age(r) <= KEEP_MS;
    readings
        .iter()
        .filter(fresh)
        .filter(|r| age(r) >= WINDOW_MS)
        .max_by_key(|r| r.boot_ms)
        .or_else(|| {
            readings
                .iter()
                .filter(fresh)
                .filter(|r| age(r) >= MIN_MS)
                .min_by_key(|r| r.boot_ms)
        })
}

/// Host and lease deltas use the same boot-clock window. A missing baseline contributes
/// nothing to measured lease use, so it cannot hide unrelated load.
fn rates(from: &Reading, to: &Reading, leases: &mut [Live]) -> f64 {
    let ticks = to.ticks.total.saturating_sub(from.ticks.total);
    let busy = to.ticks.busy.saturating_sub(from.ticks.busy);
    let window_usec = to.boot_ms.saturating_sub(from.boot_ms) as f64 * 1000.0;
    for l in leases {
        let start = from.runs.get(&registration_key(l));
        l.cpu_threads = l.cpu_usec.zip(start).and_then(|(now, then)| {
            (window_usec > 0.0)
                .then(|| now.checked_sub(*then).map(|used| used as f64 / window_usec))
                .flatten()
        });
    }
    if ticks == 0 {
        // No time between the readings tells nothing of the load, so every CPU counts as busy.
        return f64::from(to.ticks.cpus);
    }
    busy as f64 / ticks as f64 * f64::from(to.ticks.cpus)
}

/// Adds `now` to the ring when the newest reading is old enough, and drops old ones.
fn keep(ring: &mut Ring, now: Reading) {
    let newest = ring.readings.iter().map(|r| r.boot_ms).max().unwrap_or(0);
    let at = now.boot_ms;
    if at.saturating_sub(newest) >= EVERY_MS {
        ring.readings.push(now);
    }
    ring.readings
        .retain(|r| at.checked_sub(r.boot_ms).is_some_and(|age| age <= KEEP_MS));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64, busy: u64, total: u64) -> Reading {
        Reading {
            boot_ms: ms,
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
        assert_eq!(pick(&ring, 10_000).map(|r| r.boot_ms), Some(9_000));
        assert_eq!(pick(&ring[2..], 10_000).map(|r| r.boot_ms), Some(9_800));
        assert!(pick(&ring[2..], 9_900).is_none(), "100 ms is too short");
        assert!(pick(&ring[..1], 20_000).is_none(), "19 s is too old");
    }

    #[test]
    fn busy_threads_are_the_busy_share_of_every_cpu() {
        let busy = rates(&at(0, 1_000, 10_000), &at(1_000, 1_800, 13_200), &mut []);
        assert!((busy - 8.0).abs() < 1e-9, "{busy}");
    }

    #[test]
    fn wall_clock_cache_entries_cannot_be_used_as_boot_time_readings() {
        let legacy = r#"{"format":1,"readings":[{"at_ms":1234,"ticks":{"busy":4,"total":8,"cpus":2},"runs":{}}]}"#;
        assert!(serde_json::from_str::<Ring>(legacy).is_err());
        assert!(pick(&[at(2_000, 0, 0)], 1_000).is_none());
    }

    #[test]
    fn the_ring_keeps_ten_seconds_of_readings_a_quarter_second_apart() {
        let mut ring = Ring::default();
        for ms in [0, 100, 300, 11_000] {
            keep(&mut ring, at(ms, 0, 0));
        }
        let kept: Vec<u64> = ring.readings.iter().map(|r| r.boot_ms).collect();
        assert_eq!(kept, vec![11_000]);
    }
}
