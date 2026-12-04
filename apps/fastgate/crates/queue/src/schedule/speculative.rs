//! The idle-only class uses the same room calculation as a suite.

use super::{Live, Machine, Reason, Verdict, Waiter};
use crate::model::{Class, RunId, Ticket};

pub(super) struct Policy<'a> {
    eligible: bool,
    foreground: bool,
    leases: &'a [Live],
    active: Option<&'a RunId>,
    planned: bool,
}

impl<'a> Policy<'a> {
    pub(super) fn new(machine: &Machine, leases: &'a [Live], waiters: &[Waiter]) -> Self {
        let foreground = leases
            .iter()
            .any(|live| live.lease.ticket.who.class != Class::Speculative)
            || waiters
                .iter()
                .any(|waiter| waiter.ticket.who.class != Class::Speculative);
        let active = leases
            .iter()
            .find(|live| live.lease.ticket.who.class == Class::Speculative)
            .map(|live| live.lease.run());
        Self {
            eligible: machine.supports_speculation(),
            foreground,
            leases,
            active,
            planned: false,
        }
    }

    pub(super) fn hold(&self, ticket: &Ticket) -> Option<Reason> {
        if ticket.who.class != Class::Speculative {
            return self
                .active
                .map(|run| Reason::SpeculativeRetiring { run: run.clone() });
        }
        (!self.eligible || self.foreground || self.occupied_by_other(ticket))
            .then_some(Reason::SpeculativeBusy)
    }

    fn occupied_by_other(&self, ticket: &Ticket) -> bool {
        match &ticket.parent {
            None => self.planned || self.active.is_some(),
            Some(parent) => !self.leases.iter().any(|live| {
                let ticket = &live.lease.ticket;
                ticket.who.class == Class::Speculative && ticket.registration() == *parent
            }),
        }
    }

    pub(super) fn observe(&mut self, ticket: &Ticket, verdict: &Verdict) {
        if ticket.who.class == Class::Speculative
            && ticket.parent.is_none()
            && matches!(verdict, Verdict::Granted { .. })
        {
            self.planned = true;
        }
    }
}
