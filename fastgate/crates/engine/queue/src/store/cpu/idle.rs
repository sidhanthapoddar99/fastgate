//! The short window that lets a run start at once on an idle machine. It may only show that outside
//! work fits in the reserve. It never lowers a grant, because in a time this short another
//! command's start, or the end of a run, looks like a program that keeps the machine busy.

use super::{EVERY_MS, KEEP_MS, MIN_MS, Read, Reading, enclosing, host_threads, reading};
use crate::machine;
use fastgate_schedule::schedule::Live;
use std::sync::OnceLock;
use std::time::Duration;

/// The shortest window that can show an idle machine. The kernel counts in steps of 10 ms, so a
/// shorter one could miss a busy thread.
const IDLE_MS: u64 = 80;
/// Less than this many busy threads lowers no grant.
pub(super) const QUIET: f64 = 0.5;

static START: OnceLock<Option<Reading>> = OnceLock::new();

/// Reads the CPU as a command starts, so its admission can look back over the command's own start
/// instead of waiting for a window. Call it once, before the command starts any process. A platform
/// that does not tell a process its own use reads nothing.
pub fn note_start() {
    START.get_or_init(|| {
        machine::own_cpu_us()?;
        let mut start = reading(&[], &machine::affinity::own()).ok()?.0;
        start.own_us = machine::own_cpu_us();
        Some(start)
    });
}

pub(super) fn start() -> Option<&'static Reading> {
    START.get()?.as_ref()
}

/// The threads this process and its children have kept busy since `start`, as a share of the window
/// from `from` to `to`, when all of that falls inside the window. Only the start can be measured
/// from: nothing this process started existed then, while at any later moment a child's own child
/// can hold work that shows up only when it ends.
pub(super) fn own_threads(from: &Reading, to: &Reading, start: Option<&Reading>) -> Option<f64> {
    let start = start.filter(|s| s.boot_ms >= from.boot_ms)?;
    let used = to.own_us?.checked_sub(start.own_us?)?;
    let elapsed = enclosing(from, to).filter(|ms| *ms > 0)?;
    Some(used as f64 / (elapsed as f64 * 1000.0))
}

/// Outside work that cannot reduce this run's grant. Over a whole sample with a live
/// runnable count, charge the larger of current and measured use so a late burst counts.
/// A short sample can only prove the machine idle.
pub(super) fn quiet(
    from: &Reading,
    now: &Reading,
    running: Option<u32>,
    start: Option<&Reading>,
    reserve: u32,
) -> Option<f64> {
    let age = now.boot_ms.checked_sub(from.boot_ms)?;
    if !(IDLE_MS..=KEEP_MS).contains(&age) {
        return None;
    }
    let outside = host_threads(from, now)? - own_threads(from, now, start).unwrap_or(0.0);
    if age >= MIN_MS
        && reserve > 0
        && let Some(count) = running
    {
        let charge = outside.max(f64::from(count.saturating_sub(1)));
        return (charge.round() <= f64::from(reserve)).then_some(charge);
    }
    if age > EVERY_MS && running? > 1 {
        return None;
    }
    (outside < QUIET).then_some(outside.max(0.0))
}

/// What a wait for a window ended with.
pub(super) enum Waited {
    /// Nothing else works on the machine: the threads other programs kept busy.
    Quiet(f64),
    /// The reading at the end of a whole window.
    Whole(Reading, Option<u32>),
}

/// Waits for a window that began at `now`. When `alone`, no run of fastgate holds a thread, and a
/// command that knows its `start` stops waiting as soon as the machine shows that it is idle.
pub(super) fn wait_window(
    now: &Reading,
    start: Option<&Reading>,
    alone: bool,
    reserve: u32,
    leases: &[Live],
    read: &mut Read<'_>,
    wait: &mut dyn FnMut(Duration),
) -> fastgate_diag::Result<Waited> {
    let mut left = EVERY_MS;
    if alone && let Some(first) = start {
        let age = |r: &Reading| now.boot_ms.saturating_sub(r.boot_ms);
        let from = start.filter(|s| age(s) < IDLE_MS).unwrap_or(now);
        // The clock's own rounding must not leave the window one short.
        let rest = IDLE_MS + 1 - age(from);
        wait(Duration::from_millis(rest));
        left -= rest;
        let (later, running) = read(leases)?;
        if let Some(outside) = quiet(from, &later, running, start, 0) {
            return Ok(Waited::Quiet(outside));
        }
        // The same reading can complete a full sample from command start. Only
        // reconsider the reserve if that sample was too short on the first try.
        if age(first) < MIN_MS
            && later.boot_ms.saturating_sub(first.boot_ms) >= MIN_MS
            && running.is_some()
            && reserve > 0
            && let Some(outside) = quiet(first, &later, running, start, reserve)
        {
            return Ok(Waited::Quiet(outside));
        }
    }
    wait(Duration::from_millis(left));
    let (later, running) = read(leases)?;
    Ok(Waited::Whole(later, running))
}

#[cfg(test)]
mod tests;
