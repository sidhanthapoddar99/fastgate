//! Count an external service once in each budget enclosing its borrowers.
//! For a stable service ID and hard limit only the largest reservation counts. Older tickets
//! without that identity must agree on the exact allowance. A nested claim cannot fund one.
pub(super) mod detail;
use crate::model::Ticket;
use std::collections::BTreeMap;
type Allowances = BTreeMap<u64, u64>;

fn limit(t: &Ticket, id: &str, cost: u64) -> u64 {
    t.ask.services.get(id).map_or(cost, |service| service.limit)
}

#[derive(Clone, Debug, Default)]
pub(super) struct Charges {
    bytes: u64,
    /// The part of `bytes` that the measured use of the budget has in it already.
    used: u64,
    services: BTreeMap<String, BTreeMap<String, Allowances>>,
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
            .filter_map(|(id, &bytes)| {
                let prior = paid.get(id)?.get(&limit(t, id, bytes))?;
                Some(bytes.min(*prior))
            })
            .fold(0u64, u64::saturating_add)
    }

    /// What other commitments may still take when considering this ticket: all of them, less what
    /// was seen in use.
    pub(super) fn other(&self, t: &Ticket) -> u64 {
        self.bytes
            .saturating_sub(self.covered(t))
            .saturating_sub(self.used)
    }

    /// What the measured use of the budget holds of them already.
    pub(super) fn used(&self) -> u64 {
        self.used
    }

    /// As [`Self::take`], for a run that the measured use of the budget holds `used` bytes of.
    pub(super) fn take_used(&mut self, t: &Ticket, bytes: u64, used: u64) {
        let debit = self.take(t, bytes);
        self.used = self.used.saturating_add(used.min(debit));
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
                let prior = paid
                    .entry(id.clone())
                    .or_default()
                    .entry(limit(t, id, *cost))
                    .or_default();
                *prior = (*prior).max(*cost);
            }
        }
        debit
    }
}
