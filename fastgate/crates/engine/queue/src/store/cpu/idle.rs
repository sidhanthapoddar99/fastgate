//! The short window that lets a run start at once on an idle machine. It may only show that nothing
//! else works on the machine. It never lowers a grant, because in a time this short another
//! command's start, or the end of a run, looks like a program that keeps the machine busy.

use super::{EVERY_MS, KEEP_MS, Read, Reading, enclosing, rates, reading};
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
/// instead of waiting for a window. Call it once, before the command does any work.
pub fn note_start() {
    START.get_or_init(|| reading(&[]).ok().map(|(now, _)| now));
}

pub(super) fn start() -> Option<&'static Reading> {
    START.get()?.as_ref()
}

/// The threads this process and its children kept busy between two readings, counted from after the
/// first to before the second, so it is never more than their share of the window. A stored `from` does
/// not know this process, so then only what it used since `start` is known, and only when it all
/// falls inside the window.
pub(super) fn own_threads(from: &Reading, to: &Reading, start: Option<&Reading>) -> Option<f64> {
    let since = from
        .own_us
        .or_else(|| start.filter(|s| s.boot_ms >= from.boot_ms)?.own_us)?
        .1;
    let used = to.own_us?.0.checked_sub(since)?;
    let elapsed = enclosing(from, to).filter(|ms| *ms > 0)?;
    Some(used as f64 / (elapsed as f64 * 1000.0))
}

/// The threads other programs kept busy between two readings of this process, when they show an
/// idle machine. The average of a window longer than an admission's own hides a burst at its end, so
/// there nothing else may be running now either.
pub(super) fn quiet(from: &Reading, now: &Reading, running: Option<u32>) -> Option<f64> {
    let age = now.boot_ms.checked_sub(from.boot_ms)?;
    if !(IDLE_MS..=KEEP_MS).contains(&age) || (age > EVERY_MS && running? > 1) {
        return None;
    }
    let outside = rates(from, now, &mut []).0 - own_threads(from, now, None)?;
    (outside < QUIET).then_some(outside.max(0.0))
}

/// What a wait for a window ended with.
pub(super) enum Waited {
    /// Nothing else works on the machine: the threads other programs kept busy.
    Quiet(f64),
    /// The reading at the end of a whole window.
    Whole(Reading, Option<u32>),
}

/// Waits for a window that began at `now`. When `alone`, no run of fastgate holds a thread, and the
/// wait ends as soon as the machine shows that it is idle.
pub(super) fn wait_window(
    now: &Reading,
    start: Option<&Reading>,
    alone: bool,
    leases: &[Live],
    read: &mut Read<'_>,
    wait: &mut dyn FnMut(Duration),
) -> fastgate_diag::Result<Waited> {
    let mut left = EVERY_MS;
    if alone && now.own_us.is_some() {
        let age = |r: &Reading| now.boot_ms.saturating_sub(r.boot_ms);
        let from = start.filter(|s| age(s) < IDLE_MS).unwrap_or(now);
        // The clock's own rounding must not leave the window one short.
        let rest = IDLE_MS + 1 - age(from);
        wait(Duration::from_millis(rest));
        left -= rest;
        let (later, running) = read(leases)?;
        if let Some(outside) = quiet(from, &later, running) {
            return Ok(Waited::Quiet(outside));
        }
    }
    wait(Duration::from_millis(left));
    let (later, running) = read(leases)?;
    Ok(Waited::Whole(later, running))
}

#[cfg(test)]
mod tests;
