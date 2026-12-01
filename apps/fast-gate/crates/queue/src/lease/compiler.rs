//! Charge a compiler's extra CPU until the capture supervisor proves its tree is gone.

use super::Lease;
use crate::model::{COMPILER_CPU, Registration};
use crate::store::compiler::{Loan, Move};
use crate::store::{LaunchRecord, Scan, Stage};
use fast_gate_diag::{
    Diagnostic, Result,
    codes::queue::{COMMAND_NOT_RUN, COMPILER_LOAN_BOOKKEEPING},
};
use fast_gate_process::process::capture::{
    CompilerCpu, Producer, Reservation, RetiredProducer, WorkCheck,
};
use fast_gate_process::process::owned::WorkPhase;
use std::sync::Mutex;
use std::time::Instant;

impl Lease {
    pub fn compiler_cpu(&self) -> Option<CompilerLoan<'_>> {
        (self
            .record
            .ticket
            .needs
            .iter()
            .any(|need| need == COMPILER_CPU)
            && self.is_child_allocation()
            && (1..4).contains(&self.threads()))
        .then(|| CompilerLoan {
            lease: self,
            warnings: Mutex::default(),
        })
    }
}

pub struct CompilerLoan<'a> {
    lease: &'a Lease,
    warnings: Mutex<Vec<Diagnostic>>,
}

impl CompilerLoan<'_> {
    pub fn take_warnings(&self) -> Vec<Diagnostic> {
        std::mem::take(
            &mut *self
                .warnings
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn exact(&self, registration: &Registration) -> Result<LaunchRecord> {
        let store = &self.lease.store;
        let record = store.registered_launch(registration)?;
        let Some(child) = record
            .slice_dir
            .as_ref()
            .filter(|_| record.stage == Stage::Running)
        else {
            return Err(refused("the native worker no longer has its running slice"));
        };
        let Some(parent) = self.lease.record.ticket.allocation_parent() else {
            return Err(refused("the compiler has no enclosing grant"));
        };
        let enclosing = store.registered_launch(parent)?;
        let Some(dir) = enclosing.slice_dir else {
            return Err(refused("the enclosing grant no longer has its slice"));
        };
        if enclosing.stage != Stage::Running || dir == *child || !child.starts_with(&dir) {
            return Err(refused(
                "the compiler is outside its running enclosing grant",
            ));
        }
        enclosing
            .slice_ownership
            .pin(&dir)
            .map_err(|why| refused(&why))?;
        super::verify_capture_scope(record.clone(), self.lease.memory())?;
        Ok(record)
    }

    fn scan(&self, registration: &Registration) -> Result<Scan> {
        let store = &self.lease.store;
        let scan = store.scan()?;
        scan.require_complete()?;
        store.verify_inherited(&scan, registration)?;
        Ok(scan)
    }

    fn peer_waits(&self, scan: &Scan) -> bool {
        let ticket = &self.lease.record.ticket;
        let is_peer = |other: &crate::model::Ticket| {
            other.run != ticket.run && other.allocation_parent() == ticket.allocation_parent()
        };
        scan.tickets.iter().chain(&scan.stalled).any(is_peer)
            || scan.returned_tickets().any(|other| is_peer(&other))
    }

    fn extra(&self, scan: &Scan) -> Result<u32> {
        if self.peer_waits(scan) {
            return Ok(0);
        }
        let ticket = &self.lease.record.ticket;
        let policy = ticket
            .policy
            .ok_or_else(|| refused("the compiler has no admission policy"))?;
        let machine = loan_machine()?;
        let budget = policy.budget(&machine).strictest(
            scan.leases
                .iter()
                .filter_map(|live| live.lease.kept.as_ref()),
        );
        let live: Vec<_> = scan.charged_leases().cloned().collect();
        let width = crate::machine::own_threads()?.min(4);
        Ok(crate::schedule::compiler_room(
            &budget,
            &machine,
            &live,
            &scan.output_debits,
            ticket,
            width.saturating_sub(self.lease.threads()),
        ))
    }

    fn return_charge(&self, producer: Producer, deadline: Instant) -> Result<()> {
        crate::bounded_io::within(Some(deadline), || {
            let store = &self.lease.store;
            let registration = self.lease.registration();
            let before = store.registered_launch(&registration)?;
            if before.compiler_cpu.is_base() {
                return Ok(());
            }
            let mut after = before.clone();
            let (pid, start) = producer.identity();
            after.compiler_cpu = before
                .compiler_cpu
                .advance(Move::Retire { pid, start })
                .ok_or_else(|| refused("retirement did not identify the charged compiler"))?;
            let prepared = store.stage_launch(self.lease.run(), &after, deadline)?;
            let admission = store.admission_for_start(Some(deadline))?;
            let installed = store.commit_launch(&admission, &registration, &before, prepared)?;
            admission
                .release()
                .map_err(|e| crate::store::io(store.root(), "unlocked", &e))?;
            installed.sync()
        })
    }
}

impl CompilerLoan<'_> {
    fn offer(
        &self,
        registration: &Registration,
        before: &LaunchRecord,
        producer: Producer,
        deadline: Instant,
    ) -> Result<Reservation> {
        let store = &self.lease.store;
        let admission = store.admission_for_start(Some(deadline))?;
        let extra = self.extra(&self.scan(registration)?)?;
        admission
            .release()
            .map_err(|e| crate::store::io(store.root(), "unlocked", &e))?;
        if extra == 0 {
            return Ok(Reservation::Base);
        }
        let mut after = before.clone();
        let (pid, start) = producer.identity();
        after.compiler_cpu = before
            .compiler_cpu
            .advance(Move::Reserve(Loan { pid, start, extra }))
            .ok_or_else(|| refused("another compiler still holds the loan"))?;
        let prepared = store.stage_launch(self.lease.run(), &after, deadline)?;
        let admission = store.admission_for_start(Some(deadline))?;
        let current = store.registered_launch(registration)?;
        if &current != before || self.extra(&self.scan(registration)?)? < extra {
            return Ok(Reservation::Base);
        }
        let published = store
            .commit_launch(&admission, registration, before, prepared)
            .and_then(|installed| {
                admission
                    .release()
                    .map_err(|e| crate::store::io(store.root(), "unlocked", &e))?;
                installed.sync()
            });
        Ok(self.confirm_offer(published))
    }

    fn confirm_offer(&self, published: Result<()>) -> Reservation {
        match published {
            Ok(()) => Reservation::Funded,
            Err(error) => {
                self.warn(format!(
                    "using the base width; funding was not confirmed. {}",
                    error.cause
                ));
                Reservation::Uncertain
            }
        }
    }

    fn handoff_width(
        &self,
        producer: Producer,
        reservation: Reservation,
        deadline: Instant,
    ) -> Result<Option<u32>> {
        let registration = self.lease.registration();
        let record = crate::bounded_io::within(Some(deadline), || self.exact(&registration))?;
        if !matches!(reservation, Reservation::Funded) {
            return Ok(Some(self.lease.threads()));
        }
        let Some(cutoff) = loan_cutoff(deadline) else {
            return Ok(None);
        };
        match crate::bounded_io::within(Some(cutoff), || {
            self.wide(&registration, &record, producer)
        }) {
            Ok(width) => Ok(width),
            Err(error) => {
                self.warn(format!(
                    "using the base width; the loan could not be rechecked. {}",
                    error.cause
                ));
                Ok(None)
            }
        }
    }

    fn wide(
        &self,
        registration: &Registration,
        record: &LaunchRecord,
        producer: Producer,
    ) -> Result<Option<u32>> {
        let loan = record
            .compiler_cpu
            .loan()
            .filter(|loan| (loan.pid, loan.start) == producer.identity())
            .ok_or_else(|| refused("the staged compiler has no matching charge"))?;
        let width = self.lease.threads() + loan.extra;
        let blocked =
            self.peer_waits(&self.scan(registration)?) || crate::machine::own_threads()? < width;
        Ok((!blocked).then_some(width))
    }
}

impl CompilerCpu for CompilerLoan<'_> {
    fn reserve(&self, producer: Producer, deadline: Instant) -> Result<Reservation> {
        let registration = self.lease.registration();
        let before = crate::bounded_io::within(Some(deadline), || self.exact(&registration))?;
        let Some(cutoff) = loan_cutoff(deadline) else {
            return Ok(Reservation::Base);
        };
        match crate::bounded_io::within(Some(cutoff), || {
            self.offer(&registration, &before, producer, cutoff)
        }) {
            Ok(reservation) => Ok(reservation),
            Err(error) => {
                self.warn(format!(
                    "using the base width; no loan could be planned. {}",
                    error.cause
                ));
                Ok(Reservation::Base)
            }
        }
    }

    fn handoff(
        &self,
        producer: Producer,
        reservation: Reservation,
        deadline: Instant,
        check: WorkCheck<'_>,
        open: &mut dyn FnMut(u32) -> Result<()>,
    ) -> Result<()> {
        let mut yielded = false;
        check(WorkPhase::Handoff, Some(deadline), &mut || {
            if let Some(width) = self.handoff_width(producer, reservation, deadline)? {
                return open(width);
            }
            yielded = true;
            Ok(())
        })?;
        if yielded {
            // The unopened gate cannot have used the extra lanes. An unconfirmed return
            // keeps the debit charged, but the base allocation remains safe.
            if let Some(cutoff) = loan_cutoff(deadline)
                && let Err(error) = self.return_charge(producer, cutoff)
            {
                self.warn(format!("using the base width; the extra lanes may stay charged until the lease ends. {}", error.cause));
            }
            check(WorkPhase::Handoff, Some(deadline), &mut || {
                open(self.lease.threads())
            })?;
        }
        Ok(())
    }

    fn retired(&self, producer: RetiredProducer, deadline: Instant) -> Result<()> {
        let producer = producer.producer();
        retry_return(deadline, |limit| self.return_charge(producer, limit))
    }

    fn warn(&self, cause: String) {
        self.warnings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Diagnostic::warning(
                &COMPILER_LOAN_BOOKKEEPING,
                format!("compiler CPU loan: {cause}"),
            ));
    }
}

/// Retry the same retired producer once within the capture's cleanup budget.
fn retry_return(
    deadline: Instant,
    mut return_charge: impl FnMut(Instant) -> Result<()>,
) -> Result<()> {
    let first = deadline.min(Instant::now() + crate::Wait::POLL);
    let result = return_charge(first);
    if result.is_err() && first < deadline && Instant::now() < deadline {
        return_charge(deadline)
    } else {
        result
    }
}

fn loan_machine() -> Result<crate::machine::Machine> {
    #[cfg(all(feature = "test-machine", feature = "test-queue"))]
    if std::env::var_os("FG_TEST_CPU_LOAN_PROBE_FAILED").is_some_and(|value| value == "1") {
        return Err(refused("the loan's CPU probe is unreadable"));
    }
    crate::admit::Probe::configured().read()
}

/// Optional bookkeeping gets one polling interval and leaves one for the ordinary gate.
fn loan_cutoff(deadline: Instant) -> Option<Instant> {
    let now = Instant::now();
    let cutoff = deadline
        .checked_sub(crate::Wait::POLL)?
        .min(now + crate::Wait::POLL);
    (cutoff > now).then_some(cutoff)
}

fn refused(why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &COMMAND_NOT_RUN,
        format!("compiler CPU loan: {why}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_failed_return_rechecks_the_same_charge_with_the_remaining_budget() {
        let end = Instant::now() + Duration::from_secs(30);
        let mut cutoffs = Vec::new();
        retry_return(end, |cutoff| {
            cutoffs.push(cutoff);
            if cutoffs.len() == 1 {
                return Err(refused("the first admission window expired"));
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(cutoffs.len(), 2);
        assert!(cutoffs[0] < end);
        assert_eq!(cutoffs[1], end);
    }

    #[test]
    fn an_unconfirmed_retry_stays_an_error_and_cannot_keep_retrying() {
        let end = Instant::now() + Duration::from_secs(30);
        let mut cutoffs = Vec::new();
        let error = retry_return(end, |cutoff| {
            cutoffs.push(cutoff);
            Err(refused("the charge could not be returned"))
        })
        .unwrap_err();
        assert_eq!(cutoffs.len(), 2);
        assert_eq!(cutoffs[1], end);
        assert!(error.cause.contains("the charge could not be returned"));
    }

    #[test]
    fn a_return_that_already_has_the_final_cutoff_is_not_retried() {
        let end = Instant::now();
        let mut cutoffs = Vec::new();
        let result = retry_return(end, |cutoff| {
            cutoffs.push(cutoff);
            Err(refused("the return expired"))
        });
        assert!(result.is_err());
        assert_eq!(cutoffs, [end]);
    }
}
