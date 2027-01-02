//! The looks at the cores of a run whose cases may all wait for something.
//!
//! A case that waits for a timer or a server holds one of the run's threads and uses no core, and
//! nothing but the cores shows it. So while a run with a Rust target goes on, a thread of its
//! coordinator looks at them again and again, and the run's table says whether one more case may
//! start ([`Turns::look`]). After a look that measured nothing no such case starts. Where the run's
//! memory is used up, the same look borrows what that case needs, and gives it back afterwards.

use super::{Failure, Place, Reserved, Work, fault, growth_limits, is_rust, owns_grant};
use crate::frame::WorkerPlan;
use fastgate_lang_rust::builds::turn;
use fastgate_queue::Lease;
use fastgate_queue::lease::{CapacityEvents, LOOKS_AGAIN};
use fastgate_queue::run_table::Turns;
use fastgate_queue::store::Cores;
use fastgate_schedule::Limits;
use fastgate_schedule::run_table::Busy;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Instant;

/// The looks of one run at its cores, and the memory that it borrows for the cases they let start.
pub(super) struct Looks<'a> {
    cores: Cores,
    measure: Option<&'a Lease>,
    turns: Turns,
    /// Confirmation can borrow memory for ordinary slots, but must never add a slot.
    confirming: bool,
    /// `None` for a run whose lease is not its own to change.
    loan: Option<Loan<'a>>,
}

impl Reserved {
    /// Does the `work` of a run at `place` that has no coordinator, with the looks at its cores
    /// when it has a Rust target.
    pub(super) fn looks(
        &self,
        (work, plan): (&Work<'_>, Option<&WorkerPlan>),
        place: Place<'_>,
    ) -> Option<Looks<'_>> {
        let targets = work.picked.targets.iter().map(String::as_str);
        let turns = || turn::open(place, self.allowance?, self.width).ok();
        let growth = growth_limits(&self.lease, plan, self.limits);
        let limits = owns_grant(&self.lease, plan, work.run_id).then_some(&growth);
        Looks::new((&self.lease, limits), work, targets, turns)
    }
}

impl<'a> Looks<'a> {
    /// The looks for a run of `targets`, when one of them is a Rust target, because only those start
    /// their cases by the run's table. With `limits` the run may borrow memory.
    pub(super) fn new<'t>(
        (lease, limits): (&'a Lease, Option<&Limits>),
        work: &Work<'_>,
        mut targets: impl Iterator<Item = &'t str>,
        turns: impl FnOnce() -> Option<Turns>,
    ) -> Option<Self> {
        if !targets.any(|target| is_rust(&work.loaded.config.runs[target].kind)) {
            return None;
        }
        let confirming = work.answered.is_some_and(|a| a.confirming);
        let ask = &lease.record().ticket.ask;
        let measure = fastgate_queue::machine::measures_runner_slice()
            && limits.is_some()
            && !ask.no_loan
            && !confirming;
        let events = limits.and_then(|limits| lease.loans(limits));
        Some(Self {
            turns: turns()?,
            cores: lease.cores()?,
            confirming,
            measure: measure.then_some(lease),
            loan: events.map(|events| Loan {
                lease,
                events,
                wanted: 0,
                refused: None,
            }),
        })
    }

    fn look(&mut self) -> Option<Busy> {
        let busy = self.cores.look()?;
        Some(Busy {
            run: hundredths(busy.run)?,
            machine: hundredths(busy.machine)?,
            usual: self.cores.usual,
        })
    }

    fn sample(
        &self,
        busy: Option<Busy>,
        lease: &Lease,
    ) -> Result<(u64, bool, Option<u32>), String> {
        let ask = &lease.record().ticket.ask;
        let proven = ask.grow.and_then(|growth| growth.cases);
        self.turns.measured_look(
            busy,
            |table| {
                let needed = ask.service_bytes > 0 || proven.is_some() || table.needs_sample();
                needed.then(|| self.cores.held()).flatten()
            },
            proven,
            Cores::EVERY,
        )
    }

    fn begin(&mut self) {
        self.look();
        if let Some(lease) = self.measure
            && lease
                .record()
                .ticket
                .ask
                .grow
                .is_some_and(|g| g.cases.is_some())
        {
            let _ = self.sample(None, lease);
        }
    }

    /// Tells the run's table what each look finds, which counts until the next one, until `ended`.
    fn until(mut self, ended: &mpsc::Receiver<()>, wake: impl Fn()) {
        let runs = || ended.try_recv() == Err(mpsc::TryRecvError::Empty);
        let extra = (!self.confirming).then_some(Cores::EVERY);
        self.begin();
        let mut widest = None;
        while ended.recv_timeout(Cores::EVERY) == Err(RecvTimeoutError::Timeout) {
            let busy = self.look();
            // A table that cannot be written stops the run at its next launch.
            let result = if let Some(lease) = self.measure {
                self.sample(busy, lease)
            } else {
                self.turns.look(busy, extra).map(|uses| (uses, false, None))
            };
            let Ok((uses, wider, cases)) = result else {
                break;
            };
            widest = widest.max(cases);
            if wider {
                wake();
            }
            if let Some(loan) = &mut self.loan {
                loan.follow(&self.turns, uses, &runs);
            }
        }
        if let Some((lease, cases)) = self.measure.zip(widest) {
            let _ = lease.note_cases(cases);
        }
        // Another run need not wait until this process has ended, but only its end is sure to give back.
        if let Some(loan) = &mut self.loan {
            loan.wanted = 0;
            loan.follow(&self.turns, 0, &|| true);
        }
    }
}

/// Looks at the cores while work goes on.
pub(super) trait During {
    fn during<T>(self, wake: impl Fn() + Send, work: impl FnOnce() -> T) -> T;
}

impl During for Option<Looks<'_>> {
    fn during<T>(self, wake: impl Fn() + Send, work: impl FnOnce() -> T) -> T {
        let Some(looks) = self else {
            return work();
        };
        std::thread::scope(|scope| {
            let (ends, ended) = mpsc::channel();
            let named = std::thread::Builder::new().name("idle-cores".into());
            // Without a thread for it no case starts beyond the slots.
            let _ = named.spawn_scoped(scope, move || looks.until(&ended, wake));
            let _ends = ends;
            work()
        })
    }
}

/// What a run borrows beside its own memory.
struct Loan<'a> {
    lease: &'a Lease,
    events: CapacityEvents,
    /// What its work could use at the last look.
    wanted: u64,
    /// When the queue last gave less than was wanted.
    refused: Option<Instant>,
}

impl Loan<'_> {
    /// Makes the loan as large as what the run's work `uses`, or could use, now. What it could use only
    /// at the last look stays, because the next case often takes the place of one that ended.
    fn follow(&mut self, turns: &Turns, uses: u64, runs: &dyn Fn() -> bool) {
        let wanted = uses.max(std::mem::replace(&mut self.wanted, uses));
        let refused = self.refused.is_some_and(|at| at.elapsed() < LOOKS_AGAIN);
        let has = self.lease.loan();
        let news = wanted.max(has) > 0 && self.events.changed();
        if !news && (wanted == has || wanted > has && refused) {
            return;
        }
        let settle = |bytes| turns.lend(bytes).map_err(fault);
        // After a table or a queue that could not be told the next look tries again.
        let _: Result<(), Failure> = self.events.lend(self.lease, wanted, runs, settle);
        self.refused = (self.lease.loan() < wanted).then(Instant::now);
    }
}

/// Never less than was measured. `None` for what is no count of cores.
fn hundredths(cores: f64) -> Option<u32> {
    (cores >= 0.0).then_some((cores * 100.0).ceil() as u32)
}

#[cfg(test)]
#[test]
fn what_is_no_count_of_cores_measured_nothing() {
    assert_eq!(hundredths(0.0), Some(0));
    assert_eq!(hundredths(1.001), Some(101));
    assert_eq!(hundredths(f64::INFINITY), Some(u32::MAX), "nothing is idle");
    for cores in [f64::NAN, -0.5, f64::NEG_INFINITY] {
        assert_eq!(hundredths(cores), None, "{cores}");
    }
}
