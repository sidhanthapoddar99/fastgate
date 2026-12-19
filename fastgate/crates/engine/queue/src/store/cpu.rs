//! The CPU sampler. Admission needs the CPU work outside fastgate as a rate over the last few
//! seconds: the one-minute load average lags, and a reserve read from it can be overcommitted for
//! a minute. So every admission of a run that has no parent reads `/proc/stat` and each running
//! lease's cgroup CPU time, keeps the reading in a short ring in `cpu.json`, and measures against
//! the newest reading at least a second old. With none old enough, it measures a fresh quarter
//! second, unless so few threads run that the reserve already leaves room for them.

use super::{Admission, Store, io};
use crate::clock::boot_ms;
use crate::machine;
use fastgate_base::kernel_files::CpuTicks;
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
/// How often the running threads are counted before that window is left out, and how far apart.
const COUNTS: usize = 5;
const APART: Duration = Duration::from_millis(2);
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
    /// busy threads and the window length in ms. `spare` is how many every waiting run leaves
    /// to other work anyway. A caller that shows the number gives none, so it is always measured.
    pub fn sample_cpu(
        &self,
        _: &Admission,
        leases: &mut [Live],
        spare: Option<u32>,
    ) -> fastgate_diag::Result<(f64, Option<u64>)> {
        let boot = super::boot_id()?;
        let stored = self.read_stored();
        let mut ring = parse_ring(stored.as_deref(), boot);
        ring.format = fastgate_schedule::model::FORMAT;
        ring.boot_id = boot.to_owned();
        let busy = measure(&mut ring, leases, spare)?;
        self.write_ring(&ring, stored.as_deref())?;
        Ok(busy)
    }

    /// Drops every reading, because a lease has ended. No later look names it, so what it used since
    /// an older reading would count as work outside fastgate, and the next run would start on too
    /// few threads for its whole life.
    pub(super) fn forget_cpu(&self) -> fastgate_diag::Result<()> {
        super::entries::remove(&self.root.join(FILE))
    }

    /// The ring's bytes, read without following a link or blocking, and bounded. A file that
    /// cannot be read gives none.
    fn read_stored(&self) -> Option<Vec<u8>> {
        super::open::read_small(&self.root.join(FILE))
            .ok()
            .flatten()
    }

    /// Writes the ring unless the file already holds exactly these bytes. A ring that neither
    /// gained nor dropped a reading serializes to the bytes it was read from, so a look that
    /// changes nothing leaves the file alone; any other difference, an unreadable file included,
    /// is written.
    fn write_ring(&self, ring: &Ring, stored: Option<&[u8]>) -> fastgate_diag::Result<()> {
        let path = self.root.join(FILE);
        let bytes = serde_json::to_vec(ring)
            .map_err(|e| io(&path, "written", &std::io::Error::other(e.to_string())))?;
        if stored == Some(bytes.as_slice()) {
            return Ok(());
        }
        #[cfg(test)]
        tests::WRITES.with(|w| w.set(w.get() + 1));
        let tmp = self.root.join(format!(".{FILE}.{}", std::process::id()));
        std::fs::write(&tmp, bytes).map_err(|e| io(&tmp, "written", &e))?;
        std::fs::rename(&tmp, &path).map_err(|e| io(&path, "written", &e))
    }
}

/// The readings kept, when `stored` holds a ring of this format from this boot. Anything else
/// gives no reading, so a fresh window is measured.
fn parse_ring(stored: Option<&[u8]>, boot: &str) -> Ring {
    stored
        .and_then(|b| serde_json::from_slice::<Ring>(b).ok())
        .filter(|r| r.format == fastgate_schedule::model::FORMAT && r.boot_id == boot)
        .unwrap_or_default()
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
fn rates(from: &Reading, to: &Reading, leases: &mut [Live]) -> (f64, Option<u64>) {
    let ticks = to.ticks.total.saturating_sub(from.ticks.total);
    let busy = to.ticks.busy.saturating_sub(from.ticks.busy);
    let cpus = f64::from(to.ticks.cpus);
    if ticks == 0
        || busy > ticks
        || to.ticks.busy < from.ticks.busy
        || from.ticks.cpus != to.ticks.cpus
    {
        // Discontinuous counters cannot prove that any processor was idle.
        return (cpus, None);
    }
    for l in leases {
        l.cpu_threads =
            lease_rate(from, to, &registration_key(l)).or_else(|| new_lease_rate(from, to, l));
    }
    let elapsed = to.boot_ms.saturating_sub(from.boot_ms);
    let window = (MIN_MS..=KEEP_MS).contains(&elapsed).then_some(elapsed);
    (busy as f64 / ticks as f64 * cpus, window)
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

/// The rate of a lease granted after `from`: its slice is its own and new, so all it has used falls
/// inside the window. Without this its CPU would count as work outside fastgate, beside its grant,
/// and the next run would start on too few threads.
fn new_lease_rate(from: &Reading, to: &Reading, lease: &Live) -> Option<f64> {
    let elapsed = to.boot_ms.checked_sub(from.boot_ms)?;
    let key = registration_key(lease);
    if elapsed == 0 || lease.age_ms >= elapsed || from.after.contains_key(&key) {
        return None;
    }
    let used = to.before.get(&key)?;
    Some(*used as f64 / (elapsed as f64 * 1000.0))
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
    pub(crate) fn sample(
        &mut self,
        leases: &mut [Live],
    ) -> fastgate_diag::Result<(f64, Option<u64>)> {
        let boot = super::boot_id()?;
        if self.ring.boot_id != boot {
            self.ring = Ring {
                boot_id: boot.to_owned(),
                ..Ring::default()
            };
        }
        measure(&mut self.ring, leases, None)
    }

    /// The threads the whole machine kept busy since this reader's last look.
    pub fn machine(&mut self) -> fastgate_diag::Result<f64> {
        self.sample(&mut []).map(|(busy, _)| busy)
    }
}

/// The threads that ran beside this one in the middle one of a few counts, when that is no more
/// than `spare`. Other work shrinks the plan only by what it uses past the reserve, so a measured
/// rate would change nothing then. A thread that only woke for a moment shows in few counts and is
/// no load. Work that happens to pause during most counts costs time, never a result.
fn few_running(spare: u32, mut count: impl FnMut() -> Option<u32>) -> Option<u32> {
    let mut counts = [0; COUNTS];
    for (n, running) in counts.iter_mut().enumerate() {
        if n > 0 {
            std::thread::sleep(APART);
        }
        *running = count()?.saturating_sub(1);
    }
    counts.sort_unstable();
    Some(counts[COUNTS / 2]).filter(|middle| *middle <= spare)
}

/// Measures against the ring's reference, or a fresh window when it has none, and keeps the
/// new reading.
fn measure(
    ring: &mut Ring,
    leases: &mut [Live],
    spare: Option<u32>,
) -> fastgate_diag::Result<(f64, Option<u64>)> {
    let mut now = reading(leases)?;
    let reference = match pick(&ring.readings, now.boot_ms) {
        Some(r) => r.clone(),
        None => {
            // A count alone cannot release an idle grant. After reclamation
            // or a stale ring, take a fresh interval on the first admission.
            let few = spare
                .filter(|_| !leases.iter().any(|live| live.can_share_cpu(FRESH_MS)))
                .and_then(|spare| few_running(spare, machine::running_threads));
            if let Some(running) = few {
                keep(ring, now);
                return Ok((f64::from(running), None));
            }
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
mod tests;
