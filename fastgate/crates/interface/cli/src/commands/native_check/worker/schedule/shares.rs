//! Which checks run side by side. Each holds its threads and its memory as a row of the run's table,
//! from before its tool starts until its result is kept.
//!
//! - A check starts when its share of the threads is free, the longest first. No shorter one passes
//!   it, so it never waits for all of them.
//! - A build says how many compilers it runs, so it needs no thread of its own: beside other checks
//!   it runs at a low priority, on the cores that they leave idle. It takes threads only when no
//!   other check needs one.
//! - A build writes to its folder, so two of them run side by side only in folders known to differ.
//! - The memory of all that runs stays within what the run has. A check that wants more than that
//!   runs alone.

mod jobs;

use fastgate_lint::tools::{LARGE_CRATE_BYTES, Takes};
use fastgate_queue::{
    Lease,
    lease::{CapacityEvents, Use},
};
use fastgate_schedule::Limits;
use fastgate_schedule::run_table::{Allowance, Answer, Ask, Demand, Long, Table};
use std::path::PathBuf;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};

/// What one check needs of the run.
pub(in super::super) struct Need {
    pub takes: Takes,
    /// The folder that a build writes to, when it is known.
    pub folder: Option<PathBuf>,
}

/// What the checks of a run share.
#[derive(Clone, Copy)]
pub(in super::super) struct Shared {
    pub threads: u32,
    /// The memory of the run's own processes. The containers of a gate are part of its grant, but
    /// not of this.
    pub memory: u64,
    /// Whether the run can tell the processes of two checks apart. If not, one runs at a time.
    pub apart: bool,
    /// Whether a program can be started at a lower priority here.
    pub low: bool,
}

impl Shared {
    pub(in super::super) fn of(lease: &Lease, apart: bool, low: bool) -> Self {
        let threads = lease.sync_growth().unwrap_or_else(|_| lease.threads());
        Self {
            threads,
            memory: lease.runner_memory(),
            apart,
            low,
        }
    }
}

/// What a check runs with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct Share {
    pub threads: u32,
    /// Whether it leaves the cores to the others and takes what they leave idle.
    pub yields: bool,
    pub pipe: Option<PathBuf>,
}

/// Calls `work` once with each check of `order` and its share.
pub(super) fn run(
    order: Vec<usize>,
    needs: &[Need],
    shared: Shared,
    grow: Option<(&Lease, Limits)>,
    work: impl Fn(usize, Share) + Sync,
) {
    let mut rows = Rows::new(order, needs, shared);
    let (tell, ended) = channel();
    let mut watch = grow.and_then(|(lease, limits)| {
        let wake = tell.clone();
        let events = lease.capacity_events(&limits, true, move || {
            let _ = wake.send(Event::Capacity);
        })?;
        (events.watches_width() || rows.shared.threads < events.ceiling())
            .then_some((lease, events))
    });
    if let Some((lease, events)) = &watch {
        rows.grow(lease, events);
    }
    let work = &work;
    std::thread::scope(|scope| {
        loop {
            while let Some((unit, mut share)) = rows.start() {
                if watch.is_some() {
                    rows.connect(unit, &mut share);
                }
                let fallback = share.clone();
                let tell = tell.clone();
                let end = End { unit, tell };
                let one = move || {
                    let _end = end;
                    work(unit, share);
                };
                let started = std::thread::Builder::new().spawn_scoped(scope, one);
                // Without another thread it runs here, and the others wait for it.
                if started.is_err() {
                    work(unit, fallback);
                }
            }
            if rows.running.is_empty() {
                break;
            }
            let watching = watch
                .as_ref()
                .filter(|(_, events)| !rows.waiting.is_empty() || events.watches_width());
            let event = if let Some((_, events)) = watching {
                match ended.recv_timeout(events.recheck_after()) {
                    Ok(event) => event,
                    Err(RecvTimeoutError::Timeout) => Event::Capacity,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(event) = ended.recv() else {
                    break;
                };
                event
            };
            match event {
                Event::Ended(unit, panicked) => {
                    rows.ended(unit, panicked);
                    if let Some((lease, events)) = &watch
                        && (!rows.waiting.is_empty()
                            || !rows.running.is_empty() && events.watches_width())
                    {
                        rows.grow(lease, events);
                    }
                }
                Event::Capacity => {
                    if let Some((lease, events)) = &watch {
                        rows.grow(lease, events);
                        if !events.watches_width() && rows.shared.threads >= events.ceiling() {
                            watch = None;
                        }
                    }
                }
            }
        }
    });
    if let Some((lease, events)) = &watch {
        rows.finish(lease, events);
    }
    // A check that never ran must not look like one that found nothing to do.
    assert!(rows.waiting.is_empty(), "a check never got its share");
}

enum Event {
    Ended(usize, bool),
    Capacity,
}

/// Tells the end of a check when it is dropped, a panic included.
struct End {
    unit: usize,
    tell: Sender<Event>,
}

impl Drop for End {
    fn drop(&mut self) {
        let _ = self
            .tell
            .send(Event::Ended(self.unit, std::thread::panicking()));
    }
}

struct Rows<'a> {
    needs: &'a [Need],
    shared: Shared,
    table: Table,
    /// The longest first.
    waiting: Vec<usize>,
    running: Vec<usize>,
    compilers: Vec<jobs::Build>,
    /// A check in line gets first use of room that just came free.
    refill: bool,
    job_bytes: Option<u64>,
}

/// Leave a large crate beside all compiler jobs. A byte remains because
/// a check taking all of nothing could never keep another one waiting.
fn allowance(memory: u64, job: Option<u64>) -> Allowance {
    let kept = if job.is_some() { LARGE_CRATE_BYTES } else { 0 };
    Allowance {
        memory: memory.saturating_sub(kept).max(1),
        most: None,
    }
}

impl<'a> Rows<'a> {
    fn new(waiting: Vec<usize>, needs: &'a [Need], shared: Shared) -> Self {
        let job_bytes = needs.iter().filter_map(|need| need.takes.job).max();
        let allowance = allowance(shared.memory, job_bytes);
        Self {
            needs,
            shared,
            table: Table::new(allowance, shared.threads),
            waiting,
            running: Vec::new(),
            compilers: Vec::new(),
            refill: false,
            job_bytes,
        }
    }

    /// The next check that may start now, which then runs.
    fn start(&mut self) -> Option<(usize, Share)> {
        if !self.running.is_empty() && !self.shared.apart {
            return None;
        }
        let Some(next) = self.on_threads().or_else(|| self.build()) else {
            if std::mem::take(&mut self.refill) {
                self.resize(self.shared.threads);
            }
            return None;
        };
        self.waiting.retain(|unit| *unit != next.0);
        self.running.push(next.0);
        Some(next)
    }

    /// The longest check that needs threads, once its share of them is free: what its tool takes
    /// beside others, or more when so few wait that each can have more.
    fn on_threads(&mut self) -> Option<(usize, Share)> {
        let mut waits = self.waiting.iter().filter(|unit| !self.builds(**unit));
        let unit = *waits.next()?;
        let waits = u32::try_from(1 + waits.count()).unwrap_or(u32::MAX);
        let (takes, free) = (self.needs[unit].takes, self.free());
        let wants = takes.share.max(free.div_ceil(waits));
        let wants = wants.min(takes.threads).min(self.shared.threads);
        // On less than half of its share it would take longer than it waits.
        let threads = Some(wants.min(free)).filter(|threads| *threads >= wants.div_ceil(2))?;
        let yields = false;
        self.takes_row(unit, threads, (1, takes.bytes)).then_some((
            unit,
            Share {
                threads,
                yields,
                pipe: None,
            },
        ))
    }

    /// The longest build whose folder nobody writes to. The first one that runs waits for the memory
    /// of all its compilers, and one beside it takes what is left.
    fn build(&mut self) -> Option<(usize, Share)> {
        let unit = self.next_build()?;
        let takes = self.needs[unit].takes;
        let others = self.waiting.iter().any(|unit| !self.builds(*unit));
        let yields = others || self.free() < self.shared.threads;
        if yields && !self.shared.low {
            return None;
        }
        let each = takes.job?;
        let funded = allowance(self.shared.memory, self.job_bytes);
        let most = funded
            .width(takes.threads.min(self.shared.threads), each)
            .max(1);
        let beside = self.running.iter().any(|unit| self.builds(*unit));
        let least = if beside { 1 } else { most };
        let threads = (least..=most).rev().find(|jobs| {
            let slots = if yields { 0 } else { *jobs };
            self.takes_row(unit, slots, (*jobs, each))
        })?;
        self.track(unit, threads, each);
        Some((
            unit,
            Share {
                threads,
                yields,
                pipe: None,
            },
        ))
    }

    fn next_build(&self) -> Option<usize> {
        self.waiting
            .iter()
            .copied()
            .find(|unit| self.builds(*unit) && self.has_its_folder(*unit))
    }

    fn builds(&self, unit: usize) -> bool {
        self.needs[unit].takes.job.is_some()
    }

    fn has_its_folder(&self, unit: usize) -> bool {
        let folder = |unit: usize| self.needs[unit].folder.as_ref();
        let mut others = self.running.iter().filter(|other| self.builds(**other));
        others.all(|other| match (folder(unit), folder(*other)) {
            (Some(own), Some(other)) => own != other,
            _ => false,
        })
    }

    /// The threads that nobody holds.
    fn free(&self) -> u32 {
        self.shared.threads.saturating_sub(self.table.in_use())
    }

    /// Whether the table gives `unit` that room now. One that does not get it leaves no mark, because
    /// it asks again when another check ends.
    fn takes_row(&mut self, unit: usize, slots: u32, (processes, each): (u32, u64)) -> bool {
        let ask = Ask::Long {
            place: u32::try_from(unit).unwrap_or(u32::MAX),
            work: Long::Suite {
                slots,
                processes,
                each,
            },
            passes: false,
        };
        match self.table.next(&unit.to_string(), ask) {
            Ok((table, Answer::Granted(_))) => {
                self.table = table;
                true
            }
            Ok((_, Answer::Wait(_))) | Err(_) => false,
        }
    }

    /// The check `unit` is gone. After a panic nothing starts any more.
    fn ended(&mut self, unit: usize, panicked: bool) {
        if panicked {
            self.waiting.clear();
        }
        self.forget(unit);
        self.running.retain(|other| *other != unit);
        if let Ok((table, _)) = self.table.next(&unit.to_string(), Ask::LongEnded) {
            self.table = table;
        }
    }

    /// Asks the queue for newly free threads and memory while units still wait, or returns
    /// borrowed reserve threads when other runs arrive.
    fn grow(&mut self, lease: &Lease, events: &CapacityEvents) {
        if self.waiting.is_empty() && !events.watches_width() {
            return;
        }
        let wanted = if self.waiting.is_empty() {
            self.wanted()
        } else {
            self.wanted().max(self.shared.threads)
        };
        let before = self.shared.memory;
        let now = Use {
            width: self.shared.threads,
            wanted,
        };
        let funded = self
            .job_bytes
            .map_or(Demand::funded(wanted), |each| Demand {
                threads: wanted,
                runner: LARGE_CRATE_BYTES,
                active: 0,
                each,
            });
        let mut settled = None;
        let next = events.adjust_checks(lease, now, funded, |width| {
            // Only a reduction must reach the tool before the queue commits.
            if width < now.width || self.held() > width {
                self.set_width(width);
                settled = Some(width);
            }
            Ok::<_, Box<fastgate_diag::Diagnostic>>(self.held())
        });
        let Ok(next) = next else {
            return;
        };
        let memory = lease.runner_memory();
        self.shared.memory = memory;
        if memory > before {
            self.table = self.table.raised(allowance(memory, self.job_bytes));
        }
        if settled != Some(next) || memory > before {
            self.set_width(next);
        }
    }

    /// Once the last tool ends, finish any return that was waiting on its
    /// in-flight jobs. A run can owe a peer threads even without reserve loans.
    fn finish(&mut self, lease: &Lease, events: &CapacityEvents) {
        if !events.borrows() {
            return;
        }
        let usual = events.usual();
        let kept = self.shared.threads.min(usual);
        let now = Use {
            width: kept,
            wanted: kept,
        };
        let _ = events.adjust(lease, now, |width| {
            self.set_width(width);
            Ok::<_, Box<fastgate_diag::Diagnostic>>(self.held())
        });
    }

    fn wanted(&self) -> u32 {
        let running = self.table.in_use().max(self.building());
        if !self.shared.apart && !self.running.is_empty() {
            return running;
        }
        let mut threads = running;
        for &unit in self.waiting.iter().filter(|unit| !self.builds(**unit)) {
            threads = threads.saturating_add(self.needs[unit].takes.threads);
            if !self.shared.apart {
                return threads;
            }
        }
        if threads > 0 && !self.shared.low {
            return threads;
        }
        // The first eligible build can use every compiler job the run gets.
        threads.saturating_add(
            self.next_build()
                .map_or(0, |unit| self.needs[unit].takes.threads),
        )
    }

    fn set_width(&mut self, slots: u32) {
        if let Ok((table, _)) = self.table.next("", Ask::Width { slots: Some(slots) }) {
            self.table = table;
            self.shared.threads = slots;
            self.refill =
                self.shared.apart && !self.compilers.is_empty() && !self.waiting.is_empty();
            self.resize(slots);
        }
    }
}

#[cfg(test)]
mod tests;
