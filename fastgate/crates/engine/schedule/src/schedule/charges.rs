//! Count an external service once in each budget enclosing its borrowers.
//! Its ID and byte allowance must agree. A nested claim cannot fund one.
use crate::model::Ticket;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub(super) struct Charges {
    bytes: u64,
    services: BTreeMap<String, BTreeMap<String, BTreeSet<u64>>>,
}

impl Charges {
    pub(super) fn covered(&self, t: &Ticket) -> u64 {
        if t.parent.is_some() || t.ask.shared_memory.is_empty() {
            return 0;
        }
        let Some(paid) = self.services.get(&t.who.project) else {
            return 0;
        };
        t.ask
            .shared_memory
            .iter()
            .filter(|(id, bytes)| paid.get(*id).is_some_and(|costs| costs.contains(*bytes)))
            .fold(0u64, |total, (_, bytes)| total.saturating_add(*bytes))
    }

    /// What other commitments already occupy when considering this ticket.
    pub(super) fn other(&self, t: &Ticket) -> u64 {
        self.bytes.saturating_sub(self.covered(t))
    }

    pub(super) fn take(&mut self, t: &Ticket, bytes: u64) -> u64 {
        let debit = bytes.saturating_sub(self.covered(t));
        self.bytes = self.bytes.saturating_add(debit);
        if t.parent.is_none()
            && !t.ask.shared_memory.is_empty()
            && t.ask.external_minimum() <= bytes
        {
            let paid = self.services.entry(t.who.project.clone()).or_default();
            for (id, cost) in &t.ask.shared_memory {
                paid.entry(id.clone()).or_default().insert(*cost);
            }
        }
        debit
    }
}
