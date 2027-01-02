//! Attribute the plan's memory charges without changing the plan. Name kept
//! services first so their borrowers only own the balance, in either scan order.
use super::{Charges, Ticket};
use crate::model::Machine;
use crate::schedule::{Live, room};
mod words;
use serde::{Deserialize, Serialize};

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryWait {
    minimum: u64,
    preferred: u64,
    services: u64,
    minimum_runner: u64,
    preferred_runner: u64,
    available: u64,
    floor: u64,
    reusable: u64,
    limit: String,
    per_thread: Option<u64>,
    budget: bool,
    holders: Vec<Holder>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Run,
    Build,
    Service,
    Offered,
    Outside,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Holder {
    kind: Kind,
    name: String,
    promised: u64,
    used: Option<u64>,
    counted: u64,
    reusable: u64,
    left_ms: Option<u64>,
}

fn minimum(t: &Ticket) -> (u64, &'static str) {
    let ask = &t.ask;
    let Some(g) = room::reducible(t) else {
        let limit = if ask.grow.is_some() && t.parent.is_none() {
            "no smaller runner size is known"
        } else {
            "fixed request"
        };
        return (ask.memory, limit);
    };
    let n = room::minimum(ask, g);
    let limit = if n == g.known.min(ask.memory) && g.known > 0 {
        "earlier runs needed this much"
    } else if n == g.min_memory {
        "one job and its required resources"
    } else {
        "75% of the request"
    };
    (n, limit)
}

impl MemoryWait {
    /// The caller supplies machine charges only, followed by offers earlier in this plan.
    pub fn new<'a>(
        machine: &Machine,
        t: &Ticket,
        budget: bool,
        live: impl IntoIterator<Item = (&'a Live, Option<u64>)>,
        offered: impl IntoIterator<Item = (&'a Ticket, u64)>,
    ) -> Self {
        let mut report = Self::request(machine, t, budget);
        let mut paid = Charges::default();
        let mut outside = machine
            .memory_total
            .saturating_sub(machine.memory_available);
        let mut live: Vec<_> = live.into_iter().collect();
        live.sort_by_key(|(l, _)| !l.lease.kept_service());
        for (l, left) in live {
            outside = outside.saturating_sub(l.held);
            report.add(t, &mut paid, &l.lease.ticket, l.charged(), Some(l), left);
        }
        for (ticket, memory) in offered {
            report.add(t, &mut paid, ticket, memory, None, None);
        }
        if !budget && outside > 0 {
            report.holders.push(Holder {
                kind: Kind::Outside,
                name: "Outside fastgate or unmeasured".into(),
                used: Some(outside),
                promised: 0,
                counted: 0,
                reusable: 0,
                left_ms: None,
            });
        }
        report
    }

    fn request(machine: &Machine, t: &Ticket, budget: bool) -> Self {
        let (minimum, limit) = minimum(t);
        let services = t.ask.service_bytes.max(t.ask.external_minimum());
        let growth = t.ask.grow;
        let preferred = t.ask.memory.max(growth.map_or(0, |g| g.wanted));
        Self {
            minimum,
            preferred,
            minimum_runner: minimum.saturating_sub(services),
            preferred_runner: preferred.saturating_sub(services),
            available: machine.memory_available,
            floor: t.policy.kept.floor,
            services,
            reusable: 0,
            limit: limit.into(),
            budget,
            per_thread: growth
                .filter(|_| services > 0)
                .map(|g| g.runner_cost())
                .filter(|n| *n > 0),
            holders: Vec::new(),
        }
    }

    fn add(
        &mut self,
        t: &Ticket,
        paid: &mut Charges,
        owner: &Ticket,
        memory: u64,
        live: Option<&Live>,
        left_ms: Option<u64>,
    ) {
        let promised = paid.take(owner, memory);
        if promised == 0 {
            return;
        }
        let covered = paid.covered(t);
        let reusable = covered.saturating_sub(self.reusable);
        self.reusable = covered;
        let (kind, name) = identity(owner, live);
        let used = live.and_then(|l| {
            if kind == Kind::Service {
                (l.held > 0).then_some(l.held)
            } else {
                l.memory_now
            }
        });
        let counted = if self.budget {
            promised
        } else {
            promised.saturating_sub(live.map_or(0, |l| l.held))
        };
        self.holders.push(Holder {
            kind,
            name,
            promised,
            used,
            counted,
            reusable,
            left_ms: if kind == Kind::Service { None } else { left_ms },
        });
    }

    pub fn total(&self) -> u64 {
        self.holders
            .iter()
            .fold(0u64, |sum, h| sum.saturating_add(h.counted))
    }
}

fn identity(owner: &Ticket, live: Option<&Live>) -> (Kind, String) {
    match live {
        None => (
            Kind::Offered,
            format!("{} ({})", owner.who.target, owner.run),
        ),
        Some(l) if l.lease.kept_service() => {
            let id = owner.run.as_str();
            (
                Kind::Service,
                owner
                    .ask
                    .services
                    .get(id)
                    .map_or_else(|| id.into(), |s| s.name.clone()),
            )
        }
        Some(_) => {
            let kind = if owner.builds.is_some() {
                Kind::Build
            } else {
                Kind::Run
            };
            (kind, format!("{} ({})", owner.who.target, owner.run))
        }
    }
}
