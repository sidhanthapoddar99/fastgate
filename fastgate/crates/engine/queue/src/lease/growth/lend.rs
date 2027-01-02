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

/// Work that can spend a larger grant within its own memory allowance.
pub(super) enum Work<'a> {
    Tests(&'a Turns),
    Checks(fastgate_schedule::run_table::Demand),
    Fixed,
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
        peers: Vec<fastgate_base::RunId>,
    },
    /// It is alone. Above `usual` it borrows, and it still does while it holds more than its width.
    Alone { usual: u32 },
    /// It borrowed and others came. It is down once it holds no more than its width and nobody
    /// waits for room it could take, and from then on it grows and waits as every other run does.
    Returns {
        waited_for: bool,
        peers: Vec<fastgate_base::RunId>,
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
    /// It first takes its part of the usual budget, with the memory for it. A loan brings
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

    /// A native check knows its compiler cost before the tool starts. Its table
    /// holds the full cost of every job, including jobs beside other checks.
    pub fn adjust_checks<E: From<Box<Diagnostic>>>(
        &self,
        lease: &Lease,
        now: Use,
        funded: fastgate_schedule::run_table::Demand,
        settle: impl FnOnce(u32) -> std::result::Result<u32, E>,
    ) -> std::result::Result<u32, E> {
        self.adjust_for(lease, now, &|| true, Work::Checks(funded), settle)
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
            Work::Tests(turns),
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
        self.adjust_for(lease, now, runs, Work::Fixed, settle)
    }

    fn adjust_for<E: From<Box<Diagnostic>>>(
        &self,
        lease: &Lease,
        now: Use,
        runs: &dyn Fn() -> bool,
        work: Work<'_>,
        settle: impl FnOnce(u32) -> std::result::Result<u32, E>,
    ) -> std::result::Result<u32, E> {
        self.pending.store(false, Ordering::Release);
        let usual = self.usual();
        // At the CPU limit a later stage may still need memory to fill
        // the threads it has. A loan never permits another CPU here.
        let mut ask = now;
        if self.borrows() || now.width >= usual {
            ask.wanted = ask.wanted.min(now.width);
        }
        let width = self
            .within_usual(lease, ask, runs, work)
            .unwrap_or(now.width);
        if !self.lends() && !self.flexible && width <= usual && !self.borrows() {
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
                let returned = record.gave_way && record.remaining_threads.is_some();
                let fit = self.fitting(lease, admission, now, returned);
                let next = fit.as_ref().map_or(now.width, |fit| fit.width);
                let gave_way = record.gave_way || fit.is_some() && next < now.width.min(granted);
                // A confirmed increase must reach the caller even when its
                // table write fails. Only a reduction needs prior settlement.
                if !self.lends() && !self.borrows() && next == charged && next == now.width {
                    return Ok(next);
                }
                let held = settle(next.min(now.width))?.min(charged);
                let saw = fit.as_ref().and_then(|fit| fit.saw);
                if let Some(fit) = fit {
                    self.borrowed.store(fit.borrows(held), Ordering::Release);
                    fit.note_return(record, charged.saturating_sub(next.max(held)));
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
    fn fitting(
        &self,
        lease: &Lease,
        admission: &Admission,
        now: Use,
        returned: bool,
    ) -> Option<Fit> {
        let store = &lease.store;
        let mut scan = store.scan().ok()?;
        if !scan.damaged.is_empty() || scan.cancels.contains(&self.registration.run) {
            return None;
        }
        let borrowed = self.borrows();
        let own = scan.registered(&self.registration)?;
        let solo = alone(&scan, own);
        self.contended.store(!solo, Ordering::Release);
        // A new stage has a fresh watch. Only the launch record still remembers
        // the threads a previous stage gave a peer. Try to recover them below.
        if !returned && !self.lends() && !borrowed && now.width <= self.usual() && solo {
            return Some(Fit {
                width: now.width,
                why: Why::Usual,
                saw: None,
            });
        }
        // The last CPU interval of a retired lease must not count as another program's work.
        store.reclaim(admission, &scan.dead).ok()?;
        let machine = self
            .queue
            .measured_after_window(admission, &mut scan)
            .ok()?;
        let own = scan.registered(&self.registration)?.clone();
        let leases: Vec<Live> = scan.charged_leases().cloned().collect();
        let saw = Some(schedule::saw(&machine, &leases, Some(&self.registration)));
        let waiting = waiting(&scan, &leases);
        let alone = waiting.is_empty() && schedule::beside(&leases, &own).next().is_none();
        // A loan brings no memory of its own.
        // A fully funded or sampled expansion has already passed admission. Do not
        // cut it back to the cold rate in the same decision when there is a peer.
        let paid = lease.width_limit().max(now.width);
        let ceiling = now.wanted.min(self.ceiling).min(paid);
        let usual = own.lease.ticket.policy.budget(&machine).threads;
        if !self.lends() || (!alone && !borrowed && own.remaining_threads.is_none()) {
            let (part, peers) = self.division(&machine, &leases, &own, ceiling, &waiting);
            let limit = if peers.is_empty() || !self.flexible {
                usual
            } else {
                part.min(usual).max(own.lease.ticket.ask.threads_min)
            };
            let mut width = now.width.min(limit);
            if width < limit
                && now.wanted > width
                && own.charged_threads() == now.width
                && (borrowed || own.remaining_threads.is_some())
                && started(&machine, &leases, &own)
            {
                width = self
                    .recover(&machine, &mut scan, leases, own, ceiling.min(limit))
                    .max(width);
            }
            return Some(Fit {
                width,
                why: Why::Home {
                    original: lease.granted_threads(),
                    peers,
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
            let (part, peers) =
                self.division(&machine, &leases, &own, ceiling.min(now.width), &waiting);
            return Some(Fit {
                width: part.min(now.width),
                why: Why::Returns {
                    peers,
                    waited_for: self.starting_beside(&machine, &mut scan).is_none(),
                },
                saw,
            });
        }
        let may_grow = own.charged_threads() == now.width && started(&machine, &leases, &own);
        let width = if may_grow {
            self.recover(&machine, &mut scan, leases, own, ceiling)
                .max(now.width)
        } else {
            now.width
        };
        Some(Fit {
            width,
            why: Why::Usual,
            saw,
        })
    }

    /// Leave room for the first waiter at each slot, just as ordinary growth does.
    fn recover(
        &self,
        machine: &Machine,
        scan: &mut Scan,
        mut leases: Vec<Live>,
        own: Live,
        ceiling: u32,
    ) -> u32 {
        let Some(next) = self.starting_beside(machine, scan) else {
            return own.charged_threads();
        };
        leases.extend(
            next.iter()
                .map(|t| schedule::expected(machine, &scan.leases, t)),
        );
        regrown(machine, &leases, own, ceiling)
    }

    /// Simulate the return before including a waiter. A blocked slot or a
    /// memory shortage will not be helped by taking away compiler jobs.
    fn division(
        &self,
        machine: &Machine,
        leases: &[Live],
        own: &Live,
        ceiling: u32,
        waiting: &[Ticket],
    ) -> (u32, Vec<fastgate_base::RunId>) {
        let minimum = own.lease.ticket.ask.threads_min.max(1);
        let part = |tickets: &[Ticket]| {
            schedule::even_part(machine, leases, own, ceiling, tickets).max(minimum)
        };
        let served = if waiting.is_empty() {
            Vec::new()
        } else {
            self.queue
                .served_beside(machine, leases, (own, part(waiting)), waiting)
        };
        let width = part(&served);
        let peers = schedule::beside(leases, own)
            .map(|p| p.lease.ticket.run.clone())
            .chain(served.into_iter().map(|t| t.run))
            .collect();
        (width, peers)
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
    fn note_return(self, record: &mut LaunchRecord, returned: u32) {
        if returned == 0 {
            return;
        }
        let (Why::Home { peers, .. } | Why::Returns { peers, .. }) = self.why else {
            return;
        };
        if !peers.is_empty() {
            record.sharing.returned = returned;
            record.sharing.for_runs = peers.into_iter().map(|r| r.to_string()).collect();
        }
    }

    /// Whether the run, which holds `held` threads, still has to give some back.
    fn borrows(&self, held: u32) -> bool {
        match self.why {
            Why::Home { original, .. } => held > self.width || self.width < original,
            Why::Alone { usual } => self.width > usual || held > self.width,
            Why::Returns { waited_for, .. } => waited_for || held > self.width,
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
