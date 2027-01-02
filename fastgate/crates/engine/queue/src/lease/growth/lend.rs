//! The width of a live run: it takes its part of the usual budget as that comes free. A run that is
//! alone also borrows the threads the reserve keeps free, and gives them back when another run comes.
//! Two numbers move apart then: the width up to which the run starts work goes down at once, and what
//! the ledger charges follows only as threads come free, so no other run starts on threads that are
//! still in use.

use super::super::Lease;
use super::CapacityEvents;
use crate::run_table::Turns;
use crate::store::{Admission, LaunchRecord, Scan, Stage};
use fastgate_base::sync::lock;
use fastgate_base::widths::Saw;
use fastgate_diag::{Diagnostic, Result, codes::queue as code};
use fastgate_schedule::model::{Machine, Ticket};
use fastgate_schedule::run_table::Allowance;
use fastgate_schedule::schedule::{self, Live};
use std::cmp::Ordering as Than;
use std::sync::atomic::Ordering;

/// The threads of a run, as its coordinator sees them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Use {
    /// Up to how many it starts work.
    pub width: u32,
    /// How many it could use.
    pub wanted: u32,
}

/// What the queue as it is says about a run's width.
struct Fit {
    width: u32,
    why: Why,
    /// `None` when the machine was not measured for it.
    saw: Option<Saw>,
}

enum Why {
    Home {
        original: u32,
    },
    /// It is alone. Above `usual` it borrows, and it still does while it holds more than its width.
    Alone {
        usual: u32,
    },
    /// It borrowed and others came. It is down once it holds no more than its width and nobody
    /// waits for room it could take, and from then on it grows and waits as every other run does.
    Returns {
        waited_for: bool,
    },
    /// It holds nothing of the reserve.
    Usual,
}

impl CapacityEvents {
    /// Whether the run may borrow of the reserve, and so has to give back.
    pub fn lends(&self) -> bool {
        self.queue.limits.lends
    }

    /// Whether the run holds threads of the reserve, or has not come down from them yet.
    pub fn borrows(&self) -> bool {
        self.borrowed.load(Ordering::Acquire)
    }

    /// The width of the run from now on: more while it is alone, its even part once others came.
    /// It first takes its part of the usual budget, with the memory for it. On a machine that does
    /// not lend its reserve that is all, because such a run has nothing to give back. A loan brings
    /// no memory and changes nothing about a limit the run still waits for. Look again only after a
    /// word of the watch: a queue that cannot be read or told now only keeps the run on its width.
    ///
    /// `settle` gets a narrower width before the ledger changes, and else the one the run has. It
    /// keeps what has not started yet within it and says how many threads the work holds then, which
    /// can be more. The ledger is charged for the width, or for what is held while that is more, and
    /// only a wider width ever raises it: threads that went back may be another run's by now. The
    /// caller gives the work a wider width only once this returned it, because by then it is charged.
    pub fn adjust<E: From<Box<Diagnostic>>>(
        &self,
        lease: &Lease,
        now: Use,
        settle: impl FnOnce(u32) -> std::result::Result<u32, E>,
    ) -> std::result::Result<u32, E> {
        self.adjust_while(lease, now, &|| true, settle)
    }

    /// Publish the whole grant so the next look repairs a failed table write.
    /// Returns the threads still in use.
    pub fn adjust_table(
        &self,
        lease: &Lease,
        wanted: u32,
        runs: &dyn Fn() -> bool,
        turns: &Turns,
        width: &mut u32,
        allowance: &mut Allowance,
    ) -> Result<u32> {
        let fault = |why: String| Box::new(Diagnostic::error(&code::COMMAND_NOT_RUN, why));
        let settle = |slots| turns.width(Some(slots)).map_err(fault);
        let before = lease.runner_memory();
        let adjusted = self.adjust_for(
            lease,
            Use {
                width: *width,
                wanted,
            },
            runs,
            Some(turns),
            settle,
        );
        if let Ok(next) = &adjusted {
            *width = *next;
        }
        // A late limit may be confirmed even if settlement then fails.
        let more = lease.runner_memory().saturating_sub(before);
        if more > 0 {
            *allowance = allowance.raised(more, *width);
        }
        // A failed sync can leave a smaller charge in place, so never restore the old width.
        adjusted?;
        turns.fund(*width, *allowance).map_err(fault)
    }

    /// As [`CapacityEvents::adjust`], but each wait for the lock ends as soon as `runs` says that the
    /// work has ended. The run then keeps its width and its charge.
    pub fn adjust_while<E: From<Box<Diagnostic>>>(
        &self,
        lease: &Lease,
        now: Use,
        runs: &dyn Fn() -> bool,
        settle: impl FnOnce(u32) -> std::result::Result<u32, E>,
    ) -> std::result::Result<u32, E> {
        self.adjust_for(lease, now, runs, None, settle)
    }

    fn adjust_for<E: From<Box<Diagnostic>>>(
        &self,
        lease: &Lease,
        now: Use,
        runs: &dyn Fn() -> bool,
        table: Option<&Turns>,
        settle: impl FnOnce(u32) -> std::result::Result<u32, E>,
    ) -> std::result::Result<u32, E> {
        self.pending.store(false, Ordering::Release);
        let usual = self.usual();
        let width = match self.borrows() || now.width >= usual {
            true => now.width,
            false => self
                .within_usual(lease, now, runs, table)
                .unwrap_or(now.width),
        };
        if !self.lends() && width <= usual && !self.borrows() {
            return Ok(width);
        }
        let now = Use { width, ..now };
        let mut raises = lock(&lease.raises);
        self.pending.store(false, Ordering::Release);
        let settled =
            |admission: &Admission, record: &mut LaunchRecord| -> std::result::Result<u32, E> {
                let granted = lease.granted_threads();
                let charged = record.charged_width(granted);
                self.settle(lease, admission, record, (charged, &mut raises))?;
                let fit = self.fitting(lease, admission, now);
                let next = fit.as_ref().map_or(now.width, |fit| fit.width);
                let gave_way = record.gave_way || fit.is_some() && next < now.width.min(granted);
                let held = settle(next.min(now.width))?.min(charged);
                let saw = fit.as_ref().and_then(|fit| fit.saw);
                if let Some(fit) = fit {
                    self.borrowed.store(fit.borrows(held), Ordering::Release);
                }
                charge(lease, admission, record, (next.max(held), gave_way), saw)?;
                Ok(next)
            };
        let next = self.recorded(lease, runs, settled)?;
        Ok(next.unwrap_or(now.width))
    }

    /// Does `change` to the launch record under the admission lock, or nothing while the queue is
    /// out of reach, the run is not the one that runs, or its work ended.
    pub(super) fn recorded<T, E: From<Box<Diagnostic>>>(
        &self,
        lease: &Lease,
        runs: &dyn Fn() -> bool,
        change: impl FnOnce(&Admission, &mut LaunchRecord) -> std::result::Result<T, E>,
    ) -> std::result::Result<Option<T>, E> {
        let registration = lease.registration();
        if self.registration != registration {
            return Ok(None);
        }
        let Ok(admission) = lease.admission_while(runs) else {
            return Ok(None);
        };
        let mut record = lease.store.registered_launch(&registration)?;
        if record.registered != Some(registration.seq) || record.stage != Stage::Running {
            return Ok(None);
        }
        change(&admission, &mut record).map(Some)
    }

    /// The width that suits the queue as it is, or `None` when it cannot be told.
    fn fitting(&self, lease: &Lease, admission: &Admission, now: Use) -> Option<Fit> {
        let store = &lease.store;
        let mut scan = store.scan().ok()?;
        if !scan.damaged.is_empty() || scan.cancels.contains(&self.registration.run) {
            return None;
        }
        let borrowed = self.borrows();
        let own = scan.registered(&self.registration)?;
        let initially_alone = alone(&scan, own);
        // It took its usual part already. Only a run that gave threads back takes them again below,
        // so the machine is not measured twice.
        if self.lends() && !borrowed && !initially_alone && own.remaining_threads.is_none() {
            return Some(Fit {
                width: now.width,
                why: Why::Usual,
                saw: None,
            });
        }
        // The last CPU interval of a retired lease must not count as another program's work.
        store.reclaim(admission, &scan.dead).ok()?;
        let machine = self.queue.measured(admission, &mut scan).ok()?;
        let own = scan.registered(&self.registration)?.clone();
        let leases: Vec<Live> = scan.charged_leases().cloned().collect();
        let saw = Some(schedule::saw(&machine, &leases, Some(&self.registration)));
        let waiting = waiting(&scan, &leases);
        let alone = waiting.is_empty() && schedule::beside(&leases, &own).next().is_none();
        // A loan brings no memory of its own.
        let ceiling = now.wanted.min(self.ceiling).min(lease.width_limit());
        let usual = own.lease.ticket.policy.budget(&machine).threads;
        if !self.lends() {
            // Use the same return path as loans. Keep charging work still running,
            // and require a fresh queue offer before restoring released slots.
            let mut width = now.width.min(usual);
            if width < usual && now.wanted > width && scan.tickets.is_empty() {
                width = regrown(&machine, &leases, own, ceiling)
                    .min(usual)
                    .min(now.wanted)
                    .max(width);
            }
            return Some(Fit {
                width,
                why: Why::Home {
                    original: lease.granted_threads(),
                },
                saw,
            });
        }
        if alone {
            let lent = schedule::lent_width(&machine, &leases, &own, ceiling);
            return Some(Fit {
                width: lent.max(now.width.min(usual)),
                why: Why::Alone { usual },
                saw,
            });
        }
        if borrowed {
            let part = |with: &[Ticket]| {
                let part = schedule::even_part(&machine, &leases, &own, ceiling, with);
                part.min(now.width)
            };
            let served =
                self.queue
                    .served_beside(&machine, &leases, (&own, part(&waiting)), &waiting);
            return Some(Fit {
                width: part(&served),
                why: Why::Returns {
                    waited_for: self.starting_beside(&machine, &mut scan).is_none(),
                },
                saw,
            });
        }
        let may_grow = own.charged_threads() == now.width && started(&machine, &leases, &own);
        let next = self.starting_beside(&machine, &mut scan);
        let width = next.filter(|_| may_grow).map_or(now.width, |next| {
            let aside = next
                .iter()
                .map(|ticket| schedule::expected(&machine, &scan.leases, ticket));
            let leases: Vec<Live> = leases.into_iter().chain(aside).collect();
            regrown(&machine, &leases, own, ceiling).max(now.width)
        });
        let why = Why::Usual;
        Some(Fit { width, why, saw })
    }

    /// The runs that start beside this one as soon as the slot they wait for comes free, or `None`
    /// while one waits for room that this run could take.
    fn starting_beside(&self, machine: &Machine, scan: &mut Scan) -> Option<Vec<Ticket>> {
        if scan.returned_tickets().next().is_some() {
            return None;
        }
        self.goes_first(machine, scan)
    }
}

impl Fit {
    /// Whether the run, which holds `held` threads, still has to give some back.
    fn borrows(&self, held: u32) -> bool {
        match self.why {
            Why::Home { original } => held > self.width || self.width < original,
            Why::Alone { usual } => self.width > usual || held > self.width,
            Why::Returns { waited_for } => waited_for || held > self.width,
            Why::Usual => false,
        }
    }
}

/// Whether nobody else holds or waits for a part of the machine.
fn alone(scan: &Scan, own: &Live) -> bool {
    let leases: Vec<Live> = scan.charged_leases().cloned().collect();
    waiting(scan, &leases).is_empty() && schedule::beside(&leases, own).next().is_none()
}

/// Whether every other run had the time to take the threads it can use of those given back. Only
/// then is what is still free left over.
fn started(machine: &Machine, leases: &[Live], own: &Live) -> bool {
    let window = machine.cpu_window_ms.unwrap_or(0);
    schedule::beside(leases, own).all(|live| live.can_share_cpu(window))
}

/// The usual growth of a run that may have given threads back.
fn regrown(machine: &Machine, leases: &[Live], mut own: Live, ceiling: u32) -> u32 {
    own.lease.grant.threads = own.charged_threads();
    own.remaining_threads = None;
    schedule::live_width(machine, leases, &own, ceiling)
}

/// The runs that wait for a part of the machine. A claim of names alone, and a run inside another
/// run's grant, take none.
fn waiting(scan: &Scan, leases: &[Live]) -> Vec<Ticket> {
    let tickets = scan.tickets.iter().cloned().chain(scan.returned_tickets());
    tickets
        .filter(|ticket| !scan.cancels.contains(&ticket.run))
        .filter(|ticket| {
            ticket.on_common(ticket.ask.threads_max) > 0
                && !ticket.ask.claims_only()
                && schedule::machine_charge(ticket, leases)
        })
        .collect()
}

/// Charges the run for `threads`. Every reader of the record knows both fields: one for more than
/// the grant and one for less.
fn charge(
    lease: &Lease,
    admission: &Admission,
    record: &mut LaunchRecord,
    (threads, gave_way): (u32, bool),
    saw: Option<Saw>,
) -> Result<()> {
    let granted = lease.granted_threads();
    let (expanded, remaining) = match threads.cmp(&granted) {
        Than::Greater => (Some(threads), None),
        Than::Equal => (None, None),
        Than::Less => (None, Some(threads.max(1))),
    };
    let held = (record.expanded_threads, record.remaining_threads);
    if (held, record.gave_way) == ((expanded, remaining), gave_way) {
        return Ok(());
    }
    record.gave_way = gave_way;
    record.borrowed |= expanded.is_some();
    let total = record.total_memory(&lease.record)?;
    let held = (granted, total);
    record.set_width((expanded, remaining), held, saw);
    lease.store.write_launch(admission, lease.run(), record)
}

#[cfg(test)]
mod tests;
