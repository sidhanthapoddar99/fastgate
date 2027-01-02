//! The CPU sampler. Admission needs the CPU work outside fastgate as a rate over the last few
//! seconds: the one-minute load average lags, and a reserve read from it can be overcommitted for
//! a minute. So every admission of a run that has no parent reads `/proc/stat` and each running
//! lease's cgroup CPU time, keeps the reading in a short ring in `cpu.json`, and measures against
//! a stored reading. When none serves and the guess it would use instead cuts the grant, it looks
//! back over the command's own start, and it waits for a window only when outside work may cost it threads.
//! A reading can also be too old to show how busy the other runs of fastgate are. Then the
//! new run waits for a window itself, after it has released the admission lock.

mod cores;
#[cfg(test)]
pub(crate) mod fake;
mod idle;

use super::{Admission, Store, io};
use crate::clock::boot_ms;
use crate::machine;
use fastgate_base::kernel_files::CpuTicks;
use fastgate_schedule::schedule::{Live, cpu_shares, machine_charge};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use cores::{Busy, Cores};
pub use idle::note_start;

const FILE: &str = "cpu.json";
/// A window at least this long gives a steady rate.
const WINDOW_MS: u64 = 1_000;
/// The shortest window used at all.
const MIN_MS: u64 = 200;
/// Readings older than this are dropped once newer ones arrive.
const KEEP_MS: u64 = 10_000;
/// A new reading joins the ring only this long after the newest one.
const EVERY_MS: u64 = 250;
/// How long a run waits for a window that begins with a reading of its own.
pub(crate) const SHORT_WINDOW: std::time::Duration = std::time::Duration::from_millis(EVERY_MS);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Reading {
    /// Empty for the host. Equal counts alone do not identify the same CPUs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    allowed: Vec<u32>,
    /// The boot clock just before the machine's ticks were read. A reading of an older version has
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    since_ms: Option<u64>,
    /// The boot clock just after them.
    boot_ms: u64,
    ticks: CpuTicks,
    /// Counters on either side of the machine reading, in microseconds by registration.
    before: BTreeMap<String, u64>,
    after: BTreeMap<String, u64>,
    /// What this process and its children had used just before the machine reading, in microseconds;
    /// for the reading a command takes as it starts, just after it. Another process cannot use it, so
    /// it is not stored.
    #[serde(skip)]
    own_us: Option<u64>,
}

/// Reads the machine and the leases' counters, with the count of running threads where there is one.
type Read<'a> = dyn FnMut(&[Live]) -> fastgate_diag::Result<(Reading, Option<u32>)> + 'a;

/// The ring. It is a cache of measurements, not a record of anyone's room, so one that cannot be
/// read is replaced on the next look without blocking admission.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Ring {
    format: u32,
    readings: Vec<Reading>,
    boot_id: String,
}

impl Ring {
    /// Takes out the readings from before the last run that started or took more threads, when a later
    /// one can begin a window. A window in which a run did not have its threads all the time charges
    /// that run all of them. A run that has had them for less than a second is charged them on any
    /// window, so it does not count.
    fn take_early(&mut self, boot_ms: u64, leases: &[Live]) -> Vec<Reading> {
        let youngest = leases
            .iter()
            .filter(|l| machine_charge(&l.lease.ticket, leases) && l.can_share_cpu(0))
            .map(Live::had_ms)
            .min();
        let age = |r: &Reading| boot_ms.saturating_sub(r.boot_ms);
        let early = |r: &Reading| youngest.is_some_and(|youngest| age(r) > youngest);
        if !(self.readings.iter()).any(|r| !early(r) && age(r) >= MIN_MS) {
            return Vec::new();
        }
        let (early, later) = std::mem::take(&mut self.readings)
            .into_iter()
            .partition(early);
        self.readings = later;
        early
    }
}

impl Store {
    /// Measures the CPU for admission over the last stored window: sets each lease's
    /// `cpu_threads`, and returns the busy threads and the window length in ms. Readings older
    /// than `KEEP_MS` are expired and never averaged; when no recent delta is available, uses the
    /// current conservative load signal on platforms with a live runnable count, or a bounded
    /// initial grant respecting `unmeasured_cap = Some((budget_threads, reserve_threads))` when
    /// live telemetry is unavailable, while recording `now` for the next look. When that signal
    /// would lower the grant and no recent reading exists, it measures the time since the command
    /// started, or else a window of `EVERY_MS`.
    pub fn sample_cpu(
        &self,
        allowed: &[u32],
        _: &Admission,
        leases: &mut [Live],
        load1: f64,
        unmeasured_cap: Option<(u32, u32)>,
    ) -> fastgate_diag::Result<(f64, Option<u64>)> {
        self.with_stored(|ring| measure(ring, leases, load1, unmeasured_cap, allowed))
    }

    /// As [`Store::sample_cpu`], for a running job or one that waited for its own window.
    /// Keep the full startup charge for new grants. For a peer old enough to
    /// lend, prefer a reading taken after it received its current grant.
    pub(crate) fn sample_own_window(
        &self,
        allowed: &[u32],
        _: &Admission,
        leases: &mut [Live],
        load1: f64,
        unmeasured_cap: Option<(u32, u32)>,
    ) -> fastgate_diag::Result<(f64, Option<u64>)> {
        self.with_stored(|ring| {
            let early = ring.take_early(boot_ms(), leases);
            let measured = measure(ring, leases, load1, unmeasured_cap, allowed);
            // A peer can still measure from an earlier reading, but keep()
            // could not expire the ones we set aside for this window.
            if !early.is_empty() {
                let now = boot_ms();
                let fresh = early.into_iter().filter(|r| fresh_at(r, now));
                ring.readings.splice(0..0, fresh);
            }
            measured
        })
    }

    /// As [`Store::sample_cpu`], for a reader such as `fastgate queue`: one reading against the
    /// stored ring as it is, never admission's window, because the reader holds the admission
    /// lock while it reads.
    pub fn look_cpu(
        &self,
        allowed: &[u32],
        _: &Admission,
        leases: &mut [Live],
        load1: f64,
        unmeasured_cap: Option<(u32, u32)>,
    ) -> fastgate_diag::Result<(f64, Option<u64>)> {
        self.with_stored(|ring| {
            look(ring, leases, load1, unmeasured_cap, |leases| {
                reading(leases, allowed)
            })
        })
    }

    /// Runs `measure` on the stored ring of this boot, and stores the ring it leaves.
    fn with_stored(
        &self,
        measure: impl FnOnce(&mut Ring) -> fastgate_diag::Result<(f64, Option<u64>)>,
    ) -> fastgate_diag::Result<(f64, Option<u64>)> {
        let boot = super::boot_id()?;
        let stored = self.read_stored();
        let mut ring = parse_ring(stored.as_deref(), boot);
        ring.format = fastgate_schedule::model::FORMAT;
        ring.boot_id = boot.to_owned();
        let busy = measure(&mut ring)?;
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
/// gives an empty ring.
fn parse_ring(stored: Option<&[u8]>, boot: &str) -> Ring {
    stored
        .and_then(|b| serde_json::from_slice::<Ring>(b).ok())
        .filter(|r| r.format == fastgate_schedule::model::FORMAT && r.boot_id == boot)
        .unwrap_or_default()
}

fn registration_key(l: &Live) -> String {
    format!("{}+{}", l.lease.run(), l.lease.ticket.seq)
}

fn reading(leases: &[Live], allowed: &[u32]) -> fastgate_diag::Result<(Reading, Option<u32>)> {
    #[cfg(test)]
    if let Some(set) = fake::reading(leases) {
        return Ok(set);
    }
    reading_with(|| lease_counters(leases), allowed.to_vec())
}

/// One reading of the machine, with what `counters` gives just before and just after it.
fn reading_with(
    counters: impl Fn() -> BTreeMap<String, u64>,
    mut allowed: Vec<u32>,
) -> fastgate_diag::Result<(Reading, Option<u32>)> {
    let own_us = machine::own_cpu_us();
    let before = counters();
    let since_ms = Some(boot_ms());
    let (ticks, running) = machine::cpu_ticks_and_running(&mut allowed)?;
    let boot_ms = boot_ms();
    let after = counters();
    Ok((
        Reading {
            allowed,
            since_ms,
            boot_ms,
            ticks,
            before,
            after,
            own_us,
        },
        running,
    ))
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

/// The newest reading at least a window old within `KEEP_MS`, else the oldest at least `MIN_MS`
/// within `KEEP_MS`. Readings older than `KEEP_MS` are never used, because averaging across a long
/// idle gap hides recent load. Readings younger than `MIN_MS` are skipped rather than waiting.
fn pick<'a>(readings: &'a [Reading], boot_ms: u64, allowed: &[u32]) -> Option<&'a Reading> {
    let age = |r: &Reading| boot_ms.checked_sub(r.boot_ms).unwrap_or(u64::MAX);
    let fresh = |r: &&Reading| age(r) <= KEEP_MS && r.allowed == allowed;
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

/// A lease's delta is taken over the time that holds the machine's window. A missing baseline contributes
/// nothing to measured lease use, so it cannot hide unrelated load.
///
/// A lease that gave threads back since `from` counts for those it kept at most, and what it used
/// beyond them comes off the busy threads too, because they are free now. If it uses them still, or
/// another program does, the count of running threads or the next window says so.
fn rates(from: &Reading, to: &Reading, leases: &mut [Live]) -> (f64, Option<u64>) {
    let Some(mut busy) = host_threads(from, to) else {
        // Discontinuous counters cannot prove that any processor was idle.
        return (f64::from(to.ticks.cpus), None);
    };
    for l in leases {
        l.cpu_threads =
            lease_rate(from, to, &registration_key(l)).or_else(|| new_lease_rate(from, to, l));
        // What a child used is a part of its parent's.
        let gave_back = l.narrowed_at_ms.is_some_and(|at| at > from.boot_ms)
            && l.lease.ticket.allocation_parent().is_none();
        if l.lease
            .ticket
            .overlap
            .is_some_and(|(common, total)| common < total)
        {
            l.cpu_threads = None;
        } else if gave_back && let Some(used) = l.cpu_threads {
            let kept = used.min(f64::from(l.charged_threads()));
            busy = (busy - used + kept).max(0.0);
            l.cpu_threads = Some(kept);
        }
    }
    let elapsed = to.boot_ms.saturating_sub(from.boot_ms);
    let window = (MIN_MS..=KEEP_MS).contains(&elapsed).then_some(elapsed);
    (busy, window)
}

/// The threads the whole machine kept busy between two readings, or `None` when its counters did not
/// run on from one to the other.
fn host_threads(from: &Reading, to: &Reading) -> Option<f64> {
    if from.allowed != to.allowed {
        return None;
    }
    let ticks = to.ticks.total.saturating_sub(from.ticks.total);
    let busy = to.ticks.busy.checked_sub(from.ticks.busy)?;
    (ticks > 0 && busy <= ticks && from.ticks.cpus == to.ticks.cpus)
        .then(|| busy as f64 / ticks as f64 * f64::from(to.ticks.cpus))
}

/// The time that surely holds the machine's window between two readings: from the clock before the
/// first ticks to the clock after the last ones. A pause between a clock and its ticks makes it
/// longer, never shorter, so no lease is credited with more than its share of the machine.
fn enclosing(from: &Reading, to: &Reading) -> Option<u64> {
    to.boot_ms
        .checked_sub(from.since_ms.unwrap_or(from.boot_ms))
}

fn lease_rate(from: &Reading, to: &Reading, registration: &str) -> Option<f64> {
    let elapsed = enclosing(from, to)?;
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
    let elapsed = enclosing(from, to)?;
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
    /// the window since this reader's last look, without sleeping.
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
        let load1 = machine::probe().map_or(0.0, |m| m.load1);
        self.look(leases, load1, |leases| reading(leases, &[]))
    }

    /// Measures one reading from `read` against this reader's ring as it is.
    fn look(
        &mut self,
        leases: &mut [Live],
        load1: f64,
        read: impl FnOnce(&[Live]) -> fastgate_diag::Result<(Reading, Option<u32>)>,
    ) -> fastgate_diag::Result<(f64, Option<u64>)> {
        look(&mut self.ring, leases, load1, None, read)
    }

    /// The threads the whole machine kept busy since this reader's last look.
    pub fn machine(&mut self) -> fastgate_diag::Result<f64> {
        self.sample(&mut []).map(|(busy, _)| busy)
    }
}

/// Measures one reading from `read` against `ring` as it is, for a reader. A reader never waits
/// for a window, as admission does: it shows what its ring holds.
fn look(
    ring: &mut Ring,
    leases: &mut [Live],
    load1: f64,
    unmeasured_cap: Option<(u32, u32)>,
    read: impl FnOnce(&[Live]) -> fastgate_diag::Result<(Reading, Option<u32>)>,
) -> fastgate_diag::Result<(f64, Option<u64>)> {
    let (now, running) = read(leases)?;
    Ok(measure_with(
        ring,
        now,
        leases,
        load1,
        running,
        unmeasured_cap,
        None,
    ))
}

/// Measures for admission against the ring's stored reference within `KEEP_MS`, keeping `now`
/// in the ring. When no recent baseline exists, falls back to the current conservative load signal
/// (or a bounded initial grant when live runnable-thread telemetry is unavailable) so an expired
/// or missing reading never over-grants onto a busy machine or stalls an idle one. Only
/// admission measures here; a reader looks once, without the short window [`measure_from`] takes.
fn measure(
    ring: &mut Ring,
    leases: &mut [Live],
    load1: f64,
    unmeasured_cap: Option<(u32, u32)>,
    allowed: &[u32],
) -> fastgate_diag::Result<(f64, Option<u64>)> {
    let machine = (if allowed.is_empty() { load1 } else { 0.0 }, unmeasured_cap);
    measure_from(
        ring,
        leases,
        machine,
        idle::start(),
        &mut |leases| reading(leases, allowed),
        &mut pause,
    )
}

/// Waits until the reading this run has just stored is a window old. Call it with the admission lock
/// released, so no other run waits for it too.
pub(crate) fn wait_for_window() {
    pause(SHORT_WINDOW);
}

fn pause(window: std::time::Duration) {
    #[cfg(test)]
    {
        tests::PAUSES.with(|p| p.set(p.get() + 1));
        fake::note_wait();
    }
    std::thread::sleep(window);
}

/// As [`measure`], with the machine read through `read` and a window waited out with `wait`.
/// `start` is the reading this command took as it began.
fn measure_from(
    ring: &mut Ring,
    leases: &mut [Live],
    (load1, unmeasured_cap): (f64, Option<(u32, u32)>),
    start: Option<&Reading>,
    read: &mut Read<'_>,
    wait: &mut dyn FnMut(std::time::Duration),
) -> fastgate_diag::Result<(f64, Option<u64>)> {
    // The CPU of a lease that this process holds is measured by its own counter, so it must not be
    // taken off a second time as the process's own use.
    let start = start.filter(|_| !holds_a_lease(leases));
    let (mut now, mut running) = read(leases)?;
    let start = start.filter(|s| s.allowed == now.allowed);
    let base = pick(&ring.readings, now.boot_ms, &now.allowed)
        .is_some_and(|r| is_base(r, now.boot_ms, running));
    if !base && guess_would_lower(&now, load1, running, leases, unmeasured_cap) {
        // The load average trails the machine by a minute, so it still carries a run that just
        // ended, and a platform without a runnable count gives half its threads. Such a guess must
        // not cut the grant for the run's whole life. The time since this command began mostly shows
        // that nothing else works, and the run starts at once. Otherwise measure a short window. A
        // quiet machine, or a ring with a reading to measure from, is admitted at once.
        let alone = cpu_shares(leases, None).granted == 0.0;
        ring.readings
            .retain(|r| r.allowed != now.allowed || is_base(r, now.boot_ms, running));
        keep(ring, now.clone());
        let reserve = unmeasured_cap.map_or(0, |(_, reserve)| reserve);
        if alone
            && let Some(first) = start
            && let Some(outside) = idle::quiet(first, &now, running, start, reserve)
        {
            return Ok((outside, None));
        }
        match idle::wait_window(&now, start, alone, reserve, leases, read, wait)? {
            idle::Waited::Quiet(outside) => return Ok((outside, None)),
            idle::Waited::Whole(later, count) => (now, running) = (later, count),
        }
    }
    let cap = unmeasured_cap;
    Ok(measure_with(ring, now, leases, load1, running, cap, start))
}

fn holds_a_lease(leases: &[Live]) -> bool {
    let own = std::process::id();
    leases.iter().any(|l| l.lease.ticket.who.pid == own)
}

fn measure_with(
    ring: &mut Ring,
    mut now: Reading,
    leases: &mut [Live],
    load1: f64,
    running: Option<u32>,
    unmeasured_cap: Option<(u32, u32)>,
    start: Option<&Reading>,
) -> (f64, Option<u64>) {
    keep_last_counters(&ring.readings, &mut now, leases);
    let busy = match pick(&ring.readings, now.boot_ms, &now.allowed) {
        Some(reference) => {
            let (measured, window) = rates(reference, &now, leases);
            // This command's own start is no work outside fastgate. Counters that did not run on say
            // nothing, so there nothing is taken off.
            let own = window.and_then(|_| idle::own_threads(reference, &now, start));
            let measured = (measured - own.unwrap_or(0.0)).max(0.0);
            if running.is_none() && window.is_some_and(|w| w > 2 * WINDOW_MS) {
                // Without live runnable-thread telemetry, a multi-second gap can dilute a recent
                // burst; use the bounded initial grant while keeping measured outside load as a
                // floor so sustained saturation still blocks admission.
                let (fallback, _) =
                    fallback_busy(now.ticks.cpus, load1, None, leases, unmeasured_cap);
                let measured_outside = (measured - cpu_shares(leases, None).granted).max(0.0);
                for l in leases.iter_mut() {
                    l.cpu_threads = None;
                }
                (
                    fallback
                        .max(measured_outside)
                        .min(f64::from(now.ticks.cpus)),
                    None,
                )
            } else {
                let guarded = guard_long_window(measured, window, now.ticks.cpus, running, leases);
                (guarded, window)
            }
        }
        None => fallback_busy(now.ticks.cpus, load1, running, leases, unmeasured_cap),
    };
    keep(ring, now);
    busy
}

/// A run whose programs have ended has no counter any more, but it stands in the queue until its end
/// is recorded. What it had used at the last look with one is still no work outside fastgate. Only
/// this measure has that number: once the window begins after its end, the run counts as one without
/// a counter.
fn keep_last_counters(readings: &[Reading], now: &mut Reading, leases: &[Live]) {
    for key in leases.iter().map(registration_key) {
        let last = readings.iter().filter_map(|r| r.after.get(&key)).max();
        if let Some(used) = last.filter(|_| !now.before.contains_key(&key)) {
            now.before.insert(key, *used);
        }
    }
}

/// Whether a reading of this age can be measured against. Without a count of running threads, a
/// long window can hide a recent burst, so there it must be short.
fn is_base(r: &Reading, boot_ms: u64, running: Option<u32>) -> bool {
    let oldest = running.map_or(2 * WINDOW_MS, |_| KEEP_MS);
    boot_ms
        .checked_sub(r.boot_ms)
        .is_some_and(|age| age <= oldest)
}

/// Whether the fallback without a reading would count work outside fastgate, and so lower a grant.
fn guess_would_lower(
    now: &Reading,
    load1: f64,
    running: Option<u32>,
    leases: &[Live],
    unmeasured_cap: Option<(u32, u32)>,
) -> bool {
    let (outside, _) = fallback_busy(now.ticks.cpus, load1, running, leases, unmeasured_cap);
    outside >= idle::QUIET
}

/// Guards an unusually long counter window (`> WINDOW_MS`, up to `KEEP_MS`) against a recent
/// burst diluted by preceding idle seconds: what runs now is the least that is busy. Only the
/// allowance that the plan adds for starting leases is taken off, so an older asleep lease cannot
/// hide outside load and a busy one is charged for what it uses now.
fn guard_long_window(
    measured_host: f64,
    window: Option<u64>,
    cpus: u32,
    running: Option<u32>,
    leases: &[Live],
) -> f64 {
    let (Some(elapsed), Some(n)) = (window, running) else {
        return measured_host;
    };
    if elapsed <= WINDOW_MS {
        return measured_host;
    }
    let cpus = f64::from(cpus);
    let instant = f64::from(n.saturating_sub(1)).clamp(0.0, cpus);
    // The plan adds what its young runs may still use to the busy threads it is given.
    measured_host.max(instant - cpu_shares(leases, window).starting)
}

/// Conservative load estimate when no counter delta in `[MIN_MS..=KEEP_MS]` is available.
/// When live runnable-thread telemetry exists (`Some(n)`), uses `max(n - 1, load1)` minus the
/// threads that fastgate's runs were granted. When telemetry is unavailable (`None`, e.g. Windows),
/// distinguishes unavailability from saturation by allowing a bounded initial grant respecting
/// grants and reserve, while still honouring `load1` if present.
fn fallback_busy(
    cpus: u32,
    load1: f64,
    running: Option<u32>,
    leases: &[Live],
    unmeasured_cap: Option<(u32, u32)>,
) -> (f64, Option<u64>) {
    let cpus = f64::from(cpus);
    let granted = cpu_shares(leases, None).granted;
    if let Some(n) = running {
        let instant = f64::from(n.saturating_sub(1));
        let load = if load1.is_finite() && load1 >= 0.0 {
            load1
        } else {
            cpus
        };
        let raw = instant.max(load).clamp(0.0, cpus);
        return ((raw - granted).max(0.0), None);
    }
    let load_outside = if load1.is_finite() && load1 >= 0.0 {
        (load1.clamp(0.0, cpus) - granted).max(0.0)
    } else {
        0.0
    };
    let bounded_outside = unmeasured_cap.map_or(0.0, |(budget, reserve)| {
        let initial = (budget / 2).max(1).min(budget);
        f64::from(reserve.saturating_add(budget.saturating_sub(initial)))
    });
    (load_outside.max(bounded_outside).min(cpus), None)
}

/// Adds `now` to the ring when the ring is empty or the newest reading is old enough, and drops
/// readings older than `KEEP_MS` while keeping at least the newest reading.
fn keep(ring: &mut Ring, now: Reading) {
    let at = now.boot_ms;
    let should_push = ring
        .readings
        .iter()
        .filter(|r| r.allowed == now.allowed)
        .map(|r| r.boot_ms)
        .max()
        .is_none_or(|newest| at.saturating_sub(newest) >= EVERY_MS);
    if should_push {
        ring.readings.push(now);
    }
    if ring.readings.len() > 1 {
        let newest = ring.readings.iter().map(|r| r.boot_ms).max().unwrap_or(at);
        ring.readings
            .retain(|r| r.boot_ms == newest || fresh_at(r, at));
    }
}

fn fresh_at(reading: &Reading, at: u64) -> bool {
    at.checked_sub(reading.boot_ms)
        .is_some_and(|age| age <= KEEP_MS)
}

#[cfg(test)]
mod tests;
