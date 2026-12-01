//! Charge a compiler's extra CPU until the capture supervisor proves its tree is gone.

use super::Lease;
use crate::model::{COMPILER_CPU, Registration};
use crate::store::compiler::{Loan, Move};
use crate::store::{LaunchRecord, Scan, Stage};
use fast_gate_diag::{Diagnostic, Result, codes::queue::COMMAND_NOT_RUN};
use fast_gate_process::process::capture::{CompilerCpu, Producer, RetiredProducer, WorkCheck};
use fast_gate_process::process::owned::WorkPhase;
use std::time::Instant;

impl Lease {
    pub fn compiler_cpu(&self) -> Option<impl CompilerCpu + '_> {
        (self
            .record
            .ticket
            .needs
            .iter()
            .any(|need| need == COMPILER_CPU)
            && self.is_child_allocation()
            && (1..4).contains(&self.threads()))
        .then_some(Compiler(self))
    }
}

struct Compiler<'a>(&'a Lease);

impl Compiler<'_> {
    fn inspect(&self, registration: &Registration) -> Result<(Scan, LaunchRecord)> {
        let store = &self.0.store;
        let record = store.registered_launch(registration)?;
        if record.stage != Stage::Running || record.slice_dir.is_none() {
            return Err(refused("the native worker no longer has its running slice"));
        }
        let scan = store.scan()?;
        scan.require_complete()?;
        store.verify_inherited(&scan, registration)?;
        let Some(parent) = self.0.record.ticket.allocation_parent() else {
            return Err(refused("the compiler has no enclosing grant"));
        };
        let enclosing = store.registered_launch(parent)?;
        let Some(dir) = enclosing.slice_dir else {
            return Err(refused("the enclosing grant no longer has its slice"));
        };
        let Some(child) = record.slice_dir.as_ref() else {
            return Err(refused("the compiler grant no longer has its slice"));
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
        Ok((scan, record))
    }

    fn peer_waits(&self, scan: &Scan) -> bool {
        let ticket = &self.0.record.ticket;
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
        let ticket = &self.0.record.ticket;
        let policy = ticket
            .policy
            .ok_or_else(|| refused("the compiler has no admission policy"))?;
        let machine = crate::admit::Probe::configured().read()?;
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
            width.saturating_sub(self.0.threads()),
        ))
    }

    fn return_charge(&self, producer: Producer, deadline: Instant) -> Result<()> {
        crate::bounded_io::within(Some(deadline), || {
            let store = &self.0.store;
            let registration = self.0.registration();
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
            let prepared = store.stage_launch(self.0.run(), &after, deadline)?;
            let admission = store.admission_for_start(Some(deadline))?;
            let installed = store.commit_launch(&admission, &registration, &before, prepared)?;
            admission
                .release()
                .map_err(|e| crate::store::io(store.root(), "unlocked", &e))?;
            installed.sync()
        })
    }
}

impl CompilerCpu for Compiler<'_> {
    fn reserve(&self, producer: Producer, deadline: Instant) -> Result<()> {
        crate::bounded_io::within(Some(deadline), || {
            let store = &self.0.store;
            let registration = self.0.registration();
            // The final observation is under admission. Prepare the durable file separately.
            let admission = store.admission_for_start(Some(deadline))?;
            let (scan, before) = self.inspect(&registration)?;
            let extra = self.extra(&scan)?;
            admission
                .release()
                .map_err(|e| crate::store::io(store.root(), "unlocked", &e))?;
            if extra == 0 {
                return Ok(());
            }
            let mut after = before.clone();
            let (pid, start) = producer.identity();
            after.compiler_cpu = before
                .compiler_cpu
                .advance(Move::Reserve(Loan { pid, start, extra }))
                .ok_or_else(|| refused("another compiler still holds this grant's loan"))?;
            let prepared = store.stage_launch(self.0.run(), &after, deadline)?;
            let admission = store.admission_for_start(Some(deadline))?;
            let (scan, current) = self.inspect(&registration)?;
            if current != before || self.extra(&scan)? < extra {
                return Ok(());
            }
            let installed = store.commit_launch(&admission, &registration, &before, prepared)?;
            admission
                .release()
                .map_err(|e| crate::store::io(store.root(), "unlocked", &e))?;
            installed.sync()
        })
    }

    fn handoff(
        &self,
        producer: Producer,
        deadline: Instant,
        check: WorkCheck<'_>,
        open: &mut dyn FnMut(u32) -> Result<()>,
    ) -> Result<()> {
        crate::bounded_io::within(Some(deadline), || {
            let registration = self.0.registration();
            let base = self.0.threads();
            let mut yield_charge = false;
            check(WorkPhase::Handoff, Some(deadline), &mut || {
                let (scan, record) = self.inspect(&registration)?;
                let Some(loan) = record.compiler_cpu.loan() else {
                    return open(base);
                };
                if (loan.pid, loan.start) != producer.identity() {
                    return Err(refused("the staged compiler does not own the loan"));
                }
                let width = base + loan.extra;
                if self.peer_waits(&scan) || crate::machine::own_threads()? < width {
                    yield_charge = true;
                    return Ok(());
                }
                open(width)
            })?;
            if yield_charge {
                // The pipe is still closed. Return the debit before an ordinary-width handoff.
                self.return_charge(producer, deadline)?;
                check(WorkPhase::Handoff, Some(deadline), &mut || open(base))?;
            }
            Ok(())
        })
    }

    fn retired(&self, producer: RetiredProducer, deadline: Instant) -> Result<()> {
        self.return_charge(producer.producer(), deadline)
    }
}

fn refused(why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &COMMAND_NOT_RUN,
        format!("compiler CPU loan: {why}"),
    ))
}
