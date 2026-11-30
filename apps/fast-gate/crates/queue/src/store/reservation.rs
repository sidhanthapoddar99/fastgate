//! The resource reservation of a child whose payload is behind its exec gate.

use super::{Admission, LaunchRecord, Scan, Store};
use crate::admit::{Probe, plan_budget};
use crate::disk::ProbeSet;
use crate::machine::Machine;
use crate::model::{Registration, Ticket};
use crate::schedule::Verdict;
use fast_gate_diag::{Diagnostic, Result, codes::queue as code};
use serde::{Deserialize, Serialize};
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Reservation {
    Reserved,
    Returned,
    Reacquired,
    ExecAuthorized,
    Running,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Move {
    Return,
    Reacquire,
    Authorize,
    Started,
}

impl Reservation {
    /// Only the initial reservation can belong to a grant that never started launching.
    pub(super) fn is_initial(self) -> bool {
        match self {
            Self::Reserved => true,
            Self::Returned | Self::Reacquired | Self::ExecAuthorized | Self::Running => false,
        }
    }

    pub(crate) fn has_exec_permission(self) -> bool {
        matches!(self, Self::ExecAuthorized | Self::Running)
    }

    /// Once permission has been sent, record the exec even if the run has since
    /// been cancelled. Its reservation stays charged until verified retirement.
    pub(crate) fn advance(self, event: Move, open: bool) -> Option<Self> {
        match (self, event, open) {
            (Self::Reserved | Self::Reacquired, Move::Return, true) => Some(Self::Returned),
            (Self::Returned, Move::Reacquire, true) => Some(Self::Reacquired),
            (Self::Reserved | Self::Reacquired, Move::Authorize, true) => {
                Some(Self::ExecAuthorized)
            }
            (Self::ExecAuthorized, Move::Started, _) => Some(Self::Running),
            _ => None,
        }
    }
}

pub(crate) struct Selection {
    pub(crate) event: Option<Move>,
    pub(crate) wait: Option<Box<Diagnostic>>,
}

impl Store {
    /// Select a reservation under the same admission lock that will record the decision.
    pub(crate) fn select_reservation(
        &self,
        registration: &Registration,
        disk: &ProbeSet,
        scan: &mut Scan,
    ) -> Result<Selection> {
        self.select_reservation_from(registration, disk, scan, || Probe::configured().read())
    }

    fn select_reservation_from(
        &self,
        registration: &Registration,
        disk: &ProbeSet,
        scan: &mut Scan,
        machine: impl FnOnce() -> Result<Machine>,
    ) -> Result<Selection> {
        scan.require_complete()?;
        let lease = scan
            .leases
            .iter()
            .find(|live| &live.lease.ticket.registration() == registration)
            .ok_or_else(|| {
                invalid(
                    registration,
                    "its registration is absent from the live inventory",
                )
            })?;
        let ticket = &lease.lease.ticket;
        let Some(parent) = ticket.allocation_parent() else {
            return Ok(Selection {
                event: None,
                wait: None,
            });
        };
        let state = self.registered_launch(registration)?.reservation;
        let returned = match state {
            Some(Reservation::Returned) => true,
            Some(Reservation::Reserved | Reservation::Reacquired) => false,
            _ => {
                return Err(invalid(
                    registration,
                    "its reservation cannot be selected for startup",
                ));
            }
        };
        // A parked contender participates on the same footing as other waiters. Consider
        // the current starter another contender if a sibling has already returned.
        let competing = scan
            .returned_tickets()
            .any(|peer| peer.allocation_parent() == Some(parent) && peer.run != registration.run);
        let old = self.check_child_capacity(scan, registration);
        let wait = match old {
            Err(d) if d.code.id != code::WOULD_WAIT.id => return Err(d),
            Err(d) if !returned => Some(d),
            _ if returned || competing => {
                // Remove the tentative grant from the planning view and retain every
                // funded output as its own debit until the grant is reissued.
                self.check_returned_limit(scan, &lease.lease)?;
                let ticket = ticket.clone();
                scan.returned.insert(registration.clone());
                self.refresh_output_debits(scan)?;
                let wait = self.plan_returned(disk, scan, &ticket, &machine()?)?;
                if wait.is_some() {
                    wait
                } else {
                    self.recheck_projected_grant(scan, registration)?
                }
            }
            _ => None,
        };
        let event = match (returned, wait.is_some()) {
            (false, true) => Some(Move::Return),
            (true, false) => Some(Move::Reacquire),
            _ => None,
        };
        Ok(Selection { event, wait })
    }

    fn recheck_projected_grant(
        &self,
        scan: &mut Scan,
        registration: &Registration,
    ) -> Result<Option<Box<Diagnostic>>> {
        scan.returned.remove(registration);
        self.refresh_output_debits(scan)?;
        match self.check_child_capacity(scan, registration) {
            Ok(()) => Ok(None),
            Err(d) if d.code.id == code::WOULD_WAIT.id => Ok(Some(d)),
            Err(d) => Err(d),
        }
    }

    fn plan_returned(
        &self,
        disk: &ProbeSet,
        scan: &mut Scan,
        own: &Ticket,
        machine: &Machine,
    ) -> Result<Option<Box<Diagnostic>>> {
        let policy = own
            .policy
            .ok_or_else(|| invalid(&own.registration(), "its waiting policy is missing"))?;
        let budget = policy
            .budget(machine)
            .strictest(scan.leases.iter().filter_map(|l| l.lease.kept.as_ref()));
        let mut tickets = scan.tickets.clone();
        tickets.extend(scan.returned_tickets());
        self.sample_child_rooms(scan, &tickets);
        let plan = plan_budget(
            &budget,
            machine,
            scan,
            tickets,
            &self.served_locked()?,
            Some(&own.run),
            disk,
        )?;
        match plan.verdict(&own.run) {
            Some(Verdict::Granted { .. }) => Ok(None),
            Some(Verdict::Waits { reason, .. }) => Ok(Some(
                Diagnostic::error(
                    &code::WOULD_WAIT,
                    format!("run {}: {}", own.run, crate::view::reason_text(reason)),
                )
                .into(),
            )),
            None => Err(invalid(
                &own.registration(),
                "its returned ticket can no longer run",
            )),
        }
    }

    pub(crate) fn reservation_update(
        &self,
        registration: &Registration,
        event: Move,
        deadline: Option<Instant>,
    ) -> Result<Option<LaunchRecord>> {
        let mut record = self.registered_launch(registration)?;
        let Some(current) = record.reservation else {
            // Machine grants and explicitly inherited commands have no reservation here.
            return Ok(None);
        };
        let open = if matches!(event, Move::Started) {
            false
        } else {
            crate::launch::check_time(deadline, None)?;
            !self.cancelled(registration)?
        };
        record.reservation = Some(current.advance(event, open).ok_or_else(|| {
            invalid(
                registration,
                &format!("its reservation cannot move from {current:?} via {event:?}"),
            )
        })?);
        Ok(Some(record))
    }

    pub(crate) fn move_reservation(
        &self,
        a: &Admission,
        registration: &Registration,
        event: Move,
        deadline: Option<Instant>,
    ) -> Result<()> {
        if let Some(record) = self.reservation_update(registration, event, deadline)? {
            self.write_launch(a, &registration.run, &record)?;
        }
        Ok(())
    }
}

fn invalid(registration: &Registration, why: &str) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::COMMAND_NOT_RUN,
        format!("run {}: {why}", registration.run),
    )
    .into()
}

#[cfg(test)]
mod tests;
