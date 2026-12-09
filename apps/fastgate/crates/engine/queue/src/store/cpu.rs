//! The CPU sampler. Admission needs the CPU work outside fastgate as a rate over the last few
//! seconds: the one-minute load average lags, and a reserve read from it can be overcommitted for
//! a minute. So every admission reads `/proc/stat` and each running lease's cgroup CPU time, keeps
//! the reading in a short ring in `cpu.json`, and measures against the newest reading at least a
//! second old. With none old enough, it measures a fresh quarter second.

use super::{Admission, Store, io};
use crate::clock::boot_ms;
use crate::machine::{self, CpuTicks};
use fastgate_schedule::schedule::Live;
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
    /// Counters on either side of the machine reading, in microseconds by registration.
    before: BTreeMap<String, u64>,
    after: BTreeMap<String, u64>,
}

/// The ring. It is a cache of measurements, not a record of anyone's room, so one that cannot be
/// read is replaced, at the cost of one fresh window.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Ring {
    format: u32,
    readings: Vec<Reading>,
    boot_id: String,
}

impl Store {
    /// Measures the CPU over the last window: sets each lease's `cpu_threads`, and returns the
    /// threads the whole machine kept busy.
    pub fn sample_cpu(&self, _: &Admission, leases: &mut [Live]) -> fastgate_diag::Result<f64> {
        let boot = super::boot_id()?;
        let mut ring = self.read_ring(boot);
        ring.boot_id = boot.to_owned();
        let busy = measure(&mut ring, leases)?;
        self.write_ring(&ring)?;
        Ok(busy)
    }

    /// The readings kept, read without following a link or blocking, and bounded. A file that cannot
    /// be read gives no reading, so a fresh window is measured.
    fn read_ring(&self, boot: &str) -> Ring {
        super::open::read_small(&self.root.join(FILE))
            .ok()
            .flatten()
            .and_then(|b| serde_json::from_slice::<Ring>(&b).ok())
            .filter(|r| r.format == fastgate_schedule::model::FORMAT && r.boot_id == boot)
            .unwrap_or_default()
    }

    fn write_ring(&self, ring: &Ring) -> fastgate_diag::Result<()> {
        let path = self.root.join(FILE);
        let tmp = self.root.join(format!(".{FILE}.{}", std::process::id()));
        let ring = Ring {
            format: fastgate_schedule::model::FORMAT,
            readings: ring.readings.clone(),
            boot_id: ring.boot_id.clone(),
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

fn reading(leases: &[Live]) -> fastgate_diag::Result<Reading> {
    let before = lease_counters(leases);
    let ticks = machine::cpu_ticks()?;
    let boot_ms = boot_ms();
    let after = lease_counters(leases);
    Ok(Reading {
        boot_ms,
        ticks,
        before,
        after,
    })
}

fn lease_counters(leases: &[Live]) -> BTreeMap<String, u64> {
    leases
        .iter()
        .filter_map(|l| {
            let used = machine::cpu_usage(l.slice.as_deref()?)?;
            Some((registration_key(l), used))
        })
        .collect()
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
    for l in leases {
        l.cpu_threads = lease_rate(from, to, &registration_key(l));
    }
    if ticks == 0 {
        // No time between the readings tells nothing of the load, so every CPU counts as busy.
        return f64::from(to.ticks.cpus);
    }
    busy as f64 / ticks as f64 * f64::from(to.ticks.cpus)
}

fn lease_rate(from: &Reading, to: &Reading, registration: &str) -> Option<f64> {
    let elapsed = to.boot_ms.checked_sub(from.boot_ms)?;
    if elapsed == 0 {
        return None;
    }
    // Using the inner interval keeps every credited tick within the machine sample window.
    let used = to
        .before
        .get(registration)?
        .checked_sub(*from.after.get(registration)?)?;
    Some(used as f64 / (elapsed as f64 * 1000.0))
}

/// A reader's own CPU readings, kept in memory between looks. A view that refreshes every second
/// measures the machine and each run against its own last reading, so it never writes the
/// sampler's file, which only a holder of the admission lock writes.
#[derive(Debug, Default)]
pub struct CpuWindow {
    ring: Ring,
}

impl CpuWindow {
    /// Sets each lease's `cpu_threads` and returns the threads the whole machine kept busy, over
    /// the window since this reader's last look. The first look measures a fresh quarter second.
    pub(crate) fn sample(&mut self, leases: &mut [Live]) -> fastgate_diag::Result<f64> {
        let boot = super::boot_id()?;
        if self.ring.boot_id != boot {
            self.ring = Ring {
                boot_id: boot.to_owned(),
                ..Ring::default()
            };
        }
        measure(&mut self.ring, leases)
    }

    /// The threads the whole machine kept busy since this reader's last look.
    pub fn machine(&mut self) -> fastgate_diag::Result<f64> {
        self.sample(&mut [])
    }
}

/// Measures against the ring's reference, or a fresh window when it has none, and keeps the
/// new reading.
fn measure(ring: &mut Ring, leases: &mut [Live]) -> fastgate_diag::Result<f64> {
    let mut now = reading(leases)?;
    let reference = match pick(&ring.readings, now.boot_ms) {
        Some(r) => r.clone(),
        None => {
            let first = now;
            std::thread::sleep(Duration::from_millis(FRESH_MS));
            now = reading(leases)?;
            ring.readings.push(first.clone());
            first
        }
    };
    let busy = rates(&reference, &now, leases);
    keep(ring, now);
    Ok(busy)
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
            before: BTreeMap::new(),
            after: BTreeMap::new(),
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
    fn lease_credit_covers_only_the_inner_interval() {
        let mut from = at(10_000, 1, 2);
        let mut to = at(10_200, 4, 10);
        from.before.insert("run".into(), 300_000);
        from.after.insert("run".into(), 600_000);
        to.before.insert("run".into(), 650_000);
        to.after.insert("run".into(), 730_000);
        assert_eq!(lease_rate(&from, &to, "run"), Some(0.25));
        to.before.insert("run".into(), 599_999);
        assert_eq!(lease_rate(&from, &to, "run"), None);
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
