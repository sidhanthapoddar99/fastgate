//! The threads other runs free, for a run whose one target runs in this process. A run of several
//! targets has a coordinator that takes them; a run of one starts no second process for it.
//!
//! Only a Rust target can use a thread it gets late: each of its cases takes a slot of the run's
//! table, which gets a slot for each new thread. Every other runner reads its width once, as it
//! starts. On a machine that lends its reserve the run borrows threads in the same way, and gives
//! them back when another run comes.

use super::idle::During;
use super::{Place, Reserved, Work, growth_limits, is_rust, owns_grant};
use crate::frame::WorkerPlan;
use fastgate_lang_rust::builds::turn;
use fastgate_queue::Lease;
use fastgate_queue::lease::CapacityEvents;
#[cfg(test)]
use fastgate_queue::lease::LOOKS_AGAIN;
use fastgate_queue::run_table::Turns;
use fastgate_schedule::run_table::Allowance;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// How often a run looks whether a case has ended that still runs on a thread it took back.
const GIVES_BACK: Duration = Duration::from_millis(50);

/// Ends the thread that grows the run, however its targets end. The run's result waits for that
/// thread, so the flag ends a look that is under way, and the word wakes a thread that waits.
struct Ends<'a> {
    told: mpsc::Sender<Told>,
    ended: &'a AtomicBool,
}

enum Told {
    /// Another run started, ended or changed what it holds.
    Capacity,
    /// The run's targets ended.
    Ended,
}

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Release);
        let _ = self.told.send(Told::Ended);
    }
}

/// A single check may choose its workers only at launch. If an earlier stage
/// gave threads back, claim what is free now. Nothing has started in this stage.
pub(super) fn stage_width(
    lease: &Lease,
    limits: fastgate_schedule::Limits,
) -> fastgate_diag::Result<u32> {
    let width = lease.threads_left();
    let wanted = lease.threads();
    if width < wanted
        && let Some(events) = lease.capacity_events(&limits.lending(false), false, || {})
    {
        return events.adjust(lease, fastgate_queue::lease::Use { width, wanted }, |_| {
            Ok(0)
        });
    }
    Ok(width)
}

impl Reserved {
    /// Runs `targets`, the run's own work at `place`, and tells it the most threads the run
    /// may get while it runs. A run that holds fewer threads than its one target could use takes
    /// more meanwhile, each time others free some. One that holds all it could use starts no thread
    /// and watches nothing.
    pub(in crate::commands::run) fn growing<T>(
        &self,
        (work, plan): (&Work<'_>, Option<&WorkerPlan>),
        place: Place<'_>,
        coordinator: bool,
        targets: impl FnOnce(u32) -> T,
    ) -> T {
        let looks = if coordinator {
            self.looks((work, plan), place)
        } else {
            None
        };
        let Some((allowance, wanted)) = self.may_grow(work, plan) else {
            return looks.during(|| {}, || targets(self.width));
        };
        let limits = growth_limits(&self.lease, plan, self.limits);
        let watch = WidthWatch::open(&self.lease, &limits, true);
        let Some((watch, turns)) = watch.zip(turn::open(place, allowance, self.width).ok()) else {
            return looks.during(|| {}, || targets(self.width));
        };
        let wake = watch.wake();
        watch.during(
            &self.lease,
            (turns, allowance),
            (self.width, wanted),
            &self.peak_width,
            |most| looks.during(wake, || targets(most)),
        )
    }

    /// The memory the run's cases share and the threads its target could use, when the run holds a
    /// grant of its own and its one target can take a thread while it runs.
    fn may_grow(&self, work: &Work<'_>, plan: Option<&WorkerPlan>) -> Option<(Allowance, u32)> {
        let [target] = work.picked.targets.as_slice() else {
            return None;
        };
        let kind = &work.loaded.config.runs[target].kind;
        let own = owns_grant(&self.lease, plan, work.run_id);
        if !own || !is_rust(kind) {
            return None;
        }
        let wanted = fastgate_run::width::leaf_width(kind);
        (wanted > self.width || self.width > 1).then_some((self.allowance?, wanted))
    }
}

/// A subscription is installed before the work starts. A wake may arrive
/// between a change to the queue and the first dispatch of that work.
pub(in crate::commands) struct WidthWatch {
    events: CapacityEvents,
    send: mpsc::Sender<Told>,
    receive: mpsc::Receiver<Told>,
}

impl WidthWatch {
    pub(in crate::commands) fn open(
        lease: &Lease,
        limits: &fastgate_schedule::Limits,
        more_memory: bool,
    ) -> Option<Self> {
        let (send, receive) = mpsc::channel();
        let wake = send.clone();
        let events = lease.capacity_events(limits, more_memory, move || {
            let _ = wake.send(Told::Capacity);
        })?;
        Some(Self {
            events,
            send,
            receive,
        })
    }

    pub(in crate::commands) fn wake(
        &self,
    ) -> impl Fn() + Send + Sync + std::panic::UnwindSafe + use<> {
        let send = self.send.clone();
        move || {
            let _ = send.send(Told::Capacity);
        }
    }

    pub(in crate::commands) fn during<T>(
        self,
        lease: &Lease,
        (turns, allowance): (Turns, Allowance),
        (width, wanted): (u32, u32),
        peak: &AtomicU32,
        work: impl FnOnce(u32) -> T,
    ) -> T {
        let Self {
            events,
            send,
            receive,
        } = self;
        // Capacity freed before the watch began wakes nobody.
        let _ = send.send(Told::Capacity);
        let most = wanted.min(events.ceiling()).max(width);
        let grows = Grows {
            lease,
            events,
            turns,
            allowance,
            width,
            peak,
            most,
        };
        let ended = &AtomicBool::new(false);
        std::thread::scope(|scope| {
            let ends = Ends { told: send, ended };
            let _ = std::thread::Builder::new()
                .name("fastgate growth".into())
                .spawn_scoped(scope, move || grows.until_ended(&receive, ended));
            let out = work(most);
            drop(ends);
            out
        })
    }
}

struct Grows<'a> {
    lease: &'a Lease,
    events: CapacityEvents,
    /// The run's table, whose slots the target's builds and cases take.
    turns: Turns,
    allowance: Allowance,
    /// The threads up to which the run starts work now.
    width: u32,
    /// Records the highest width reached for the final report.
    peak: &'a AtomicU32,
    /// The most it may get.
    most: u32,
}

impl Grows<'_> {
    /// Takes what is free at each word of `told` and gives it to the target, until the run ends or
    /// has all it could use. A run that borrows goes on, because others may come.
    fn until_ended(mut self, told: &mpsc::Receiver<Told>, ended: &AtomicBool) {
        let runs = || !ended.load(Ordering::Acquire);
        while next(told, ended, self.events.recheck_after(), || self.over()) {
            // Do not expand a tail with unused slots. Keep listening for later work.
            let wanted = match self.turns.quiet_width() {
                Ok(None) => self.most,
                Ok(Some(held)) => held.max(1),
                Err(_) => self.width,
            };
            let adjusted = self.events.adjust_table(
                self.lease,
                wanted,
                &runs,
                &self.turns,
                &mut self.width,
                &mut self.allowance,
            );
            self.peak.fetch_max(self.width, Ordering::AcqRel);
            // Even at the ceiling the work may not have heard about the last grant.
            if full(
                self.width,
                self.most,
                self.events.watches_width(),
                adjusted.is_ok(),
            ) {
                break;
            }
        }
    }

    /// The threads that work still uses beyond the run's width. Only a run that borrows gives some
    /// back.
    fn over(&self) -> u32 {
        if !self.events.watches_width() {
            return 0;
        }
        let used = self.turns.width(None);
        used.map_or(0, |used| used.saturating_sub(self.width))
    }
}

/// A run that can borrow must listen for other runs even at its ceiling.
fn full(width: u32, most: u32, lends: bool, written: bool) -> bool {
    written && !lends && width >= most
}

/// Waits until it is worth another look, or gives `false` once the run's targets `ended`: a change
/// that was told before their end and not looked at yet gets no look. The run looks without a word
/// too, `again` after the last look, and as soon as work ended that used a thread `over` its width.
fn next(
    told: &mpsc::Receiver<Told>,
    ended: &AtomicBool,
    again: Duration,
    over: impl Fn() -> u32,
) -> bool {
    let before = over();
    let from = Instant::now();
    loop {
        let word = told.recv_timeout(match before {
            0 => again,
            _ => GIVES_BACK,
        });
        if ended.load(Ordering::Acquire) {
            return false;
        }
        match word {
            Ok(Told::Capacity) => return true,
            // The same work still uses the threads that were taken back.
            Err(RecvTimeoutError::Timeout)
                if before > 0 && from.elapsed() < again && over() == before => {}
            Err(RecvTimeoutError::Timeout) => return true,
            Ok(Told::Ended) | Err(RecvTimeoutError::Disconnected) => return false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaching_the_ceiling_still_needs_a_successful_table_change() {
        assert!(full(2, 2, false, true));
        assert!(!full(2, 2, false, false), "the table still needs the grant");
        assert!(!full(2, 2, true, true), "borrowed threads can go back");
        assert!(!full(1, 2, false, true), "another thread could come free");
    }

    #[test]
    fn a_change_told_before_the_end_and_not_looked_at_yet_gets_no_look() {
        let (told, receive) = mpsc::channel();
        let ended = &AtomicBool::new(false);
        let ends = Ends {
            told: told.clone(),
            ended,
        };
        told.send(Told::Capacity).unwrap();
        assert!(next(&receive, ended, LOOKS_AGAIN, || 0));
        told.send(Told::Capacity).unwrap();
        drop(ends);
        assert!(!next(&receive, ended, LOOKS_AGAIN, || 0));
    }

    /// Nobody tells a run that a case of its own ended, so it looks at its own table.
    #[test]
    fn a_run_looks_as_soon_as_work_on_a_thread_it_took_back_ended() {
        let (_told, receive) = mpsc::channel();
        // Three looks at the table find four threads in use, and the next one finds three.
        let looks = std::cell::Cell::new(0);
        let over = || {
            looks.set(looks.get() + 1);
            if looks.get() > 3 { 3 } else { 4 }
        };
        let from = Instant::now();
        let ended = &AtomicBool::new(false);
        assert!(next(&receive, ended, LOOKS_AGAIN, over));
        assert_eq!(looks.get(), 4);
        assert!(from.elapsed() < LOOKS_AGAIN);
    }

    /// A build keeps the threads it started with for minutes, and a notice can be lost meanwhile.
    #[test]
    fn a_long_build_over_the_width_does_not_hold_back_the_next_look() {
        let (_told, receive) = mpsc::channel();
        let ended = &AtomicBool::new(false);
        let looks = std::cell::Cell::new(0);
        // The build ends the run in this test, so a wait that goes on for as long ends too.
        let over = || {
            looks.set(looks.get() + 1);
            ended.store(looks.get() > 60, Ordering::Release);
            10
        };
        assert!(
            next(&receive, ended, 4 * GIVES_BACK, over),
            "it never looked"
        );
    }
}
