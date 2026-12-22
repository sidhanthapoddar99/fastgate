//! A run that starts beside others can find no CPU reading that shows how busy they are: the last
//! one is gone, or it is older than one of them. The plan then charges them all their threads, and
//! the new run would start on the few that are left, although most of the machine may be idle. So it
//! waits for one window, with the admission lock released, and plans again. The first plan has
//! stored the reading that the window begins with. A run waits only when the window could start it
//! on more threads.

use super::super::plan::{Caller, plan_for};
use super::super::waiting_with;
use super::Queue;
use crate::store::{SHORT_WINDOW, Scan};
use fastgate_diag::Result;
use fastgate_schedule::Wait;
use fastgate_schedule::model::{Machine, Pace, Ticket};
use fastgate_schedule::schedule::{Live, Plan, Verdict};
use std::time::Instant;

impl Queue {
    /// Whether one more window of CPU readings could start `own` on more threads than `plan` does.
    pub(super) fn window_could_widen(
        &self,
        own: &Ticket,
        wait: Wait,
        (scan, plan, machine): (&Scan, &Plan, &Machine),
        disk: &crate::disk::ProbeSet,
    ) -> Result<bool> {
        let now = threads(plan, own);
        // A run that waits for its turn looks again after a moment, which gives it a window.
        let looks_again = now.is_none() && wait.poll().is_some();
        if looks_again
            || now >= Some(own.ask.threads_max)
            || own.allocation_parent().is_some()
            || !self.counts_cpu()
            || !has_time(wait)
        {
            return Ok(false);
        }
        let Some((machine, leases)) = at_best(machine, &scan.leases) else {
            return Ok(false);
        };
        let scan = Scan {
            leases,
            ..scan.clone()
        };
        let caller = Caller {
            run: &own.run,
            waits: wait.deadline().is_some(),
        };
        let tickets = waiting_with(own, &scan);
        let plan = plan_for(&self.limits, &machine, &scan, tickets, Some(caller), disk)?;
        let best = threads(&plan, own);
        Ok(best > now && pays(own.pace, now, best))
    }
}

/// The threads `plan` starts `own` on, or `None` when it does not start.
fn threads(plan: &Plan, own: &Ticket) -> Option<u32> {
    match plan.verdict(&own.run) {
        Some(Verdict::Granted { threads, .. }) => Some(*threads),
        _ => None,
    }
}

/// Whether a run that has to start by a deadline can wait for a window and still plan in time.
fn has_time(wait: Wait) -> bool {
    wait.deadline()
        .is_none_or(|end| end.saturating_duration_since(Instant::now()) > 2 * SHORT_WINDOW)
}

/// Whether a run of known pace saves more time on `best` threads than the window takes.
fn pays(pace: Option<Pace>, now: Option<u32>, best: Option<u32>) -> bool {
    let known = pace.zip(now).zip(best);
    known.is_none_or(|((pace, now), best)| {
        let saved = pace.wall_at(now).saturating_sub(pace.wall_at(best));
        u128::from(saved) > SHORT_WINDOW.as_millis()
    })
}

/// The machine and its leases as the next window shows them at best: the leases that it covers and
/// this one does not are idle, and so is everything outside fastgate. `None` when there is no such
/// lease, because then the next window shows nothing new.
fn at_best(machine: &Machine, leases: &[Live]) -> Option<(Machine, Vec<Live>)> {
    let next = u64::try_from(SHORT_WINDOW.as_millis()).unwrap_or(u64::MAX);
    let mut news = false;
    let leases = leases.iter().cloned().map(|mut live| {
        let covered = machine.cpu_window_ms.is_some_and(|w| live.can_share_cpu(w));
        live.age_ms = live.age_ms.saturating_add(next);
        if !covered && live.can_share_cpu(next) {
            live.cpu_threads = Some(0.0);
            news = true;
        }
        live
    });
    let leases = leases.collect();
    let machine = Machine {
        busy_threads: 0.0,
        cpu_window_ms: Some(next),
        ..machine.clone()
    };
    news.then_some((machine, leases))
}

#[cfg(test)]
mod tests;
