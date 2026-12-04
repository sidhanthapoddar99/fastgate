//! The order waiting runs are considered in.
//!
//! Nested claims go first, because their parents already hold grants. Then:
//!
//! 1. A run that has waited past the starvation bound goes first, oldest first.
//! 2. Then a landing gate, then everything else.
//! 3. Within a priority, the edit lane before a suite. Measured short jobs in the normal edit
//!    lane go by expected duration, shortest first.
//! 4. Then projects take turns: a run's turn is how many runs its project already has
//!    running, plus how many of its project's runs in the same class asked before it.
//! 5. On the same turn, the project that got a grant longer ago first.
//! 6. Then the oldest first, and the run ID last, so every process sorts the same way.

use super::{Waiter, short_ask};
use crate::machine::Machine;
use crate::model::{Budget, Class, Priority, Ticket};
use std::collections::BTreeMap;

/// One waiter's place in the order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    speculative: bool,
    independent: bool,
    /// False for a starved run, so it sorts first.
    fresh: bool,
    starved_at: (u64, u64),
    priority: Priority,
    class: Class,
    duration: u64,
    turn: usize,
    served: u64,
    arrival: (u64, u64),
    run: String,
}

impl Key {
    fn new(w: &Waiter, turn: usize, now_ms: u64, budget: &Budget, machine: &Machine) -> Self {
        let t = &w.ticket;
        let age_limit = t
            .policy
            .map_or(budget.starve_after_ms, |p| p.starve_after_ms);
        let starved = starved(t, now_ms, age_limit);
        let (sequence, time, _) = t.arrival();
        let arrival = (sequence, time);
        Self {
            speculative: t.who.class == Class::Speculative,
            independent: !super::nested_claim(t),
            fresh: !starved,
            starved_at: if starved { arrival } else { (0, 0) },
            priority: t.who.priority,
            class: t.who.class,
            duration: if starved {
                u64::MAX
            } else {
                short_duration(t, budget, machine).unwrap_or(u64::MAX)
            },
            turn,
            served: w.served_ms,
            arrival,
            run: t.run.to_string(),
        }
    }
}

/// The indexes of `waiters` in the order they are considered. `running` counts each project's
/// running leases.
pub fn order(
    waiters: &[Waiter],
    running: &BTreeMap<&str, usize>,
    now_ms: u64,
    budget: &Budget,
    machine: &Machine,
) -> Vec<usize> {
    let turns = turns(waiters, running);
    let mut keyed: Vec<(Key, usize)> = waiters
        .iter()
        .enumerate()
        .map(|(i, w)| (Key::new(w, turns[i], now_ms, budget, machine), i))
        .collect();
    keyed.sort();
    keyed.into_iter().map(|(_, i)| i).collect()
}

fn short_duration(ticket: &Ticket, budget: &Budget, machine: &Machine) -> Option<u64> {
    let duration = ticket.expected_ms?;
    if ticket.who.class != Class::Edit || ticket.who.priority != Priority::Normal {
        return None;
    }
    let budget = ticket
        .policy
        .map_or(*budget, |policy| policy.budget(machine));
    short_ask(&budget, &ticket.ask, Some(duration)).then_some(duration)
}

/// Whether `t` has waited past the bound.
pub fn starved(t: &Ticket, now_ms: u64, starve_after_ms: u64) -> bool {
    let age = t.registered_tick.map_or_else(
        || now_ms.saturating_sub(t.asked_at_ms),
        |tick| crate::model::boot_ms().saturating_sub(tick),
    );
    t.who.class != Class::Speculative && age >= starve_after_ms
}

/// Each waiter's turn within its project, priority and class.
fn turns(waiters: &[Waiter], running: &BTreeMap<&str, usize>) -> Vec<usize> {
    let mut by_group: BTreeMap<(&str, Priority, Class), Vec<usize>> = BTreeMap::new();
    for (i, w) in waiters.iter().enumerate() {
        let who = &w.ticket.who;
        by_group
            .entry((who.project.as_str(), who.priority, who.class))
            .or_default()
            .push(i);
    }
    let mut turns = vec![0; waiters.len()];
    for ((project, ..), mut members) in by_group {
        members.sort_by(|&i, &j| {
            waiters[i]
                .ticket
                .arrival()
                .cmp(&waiters[j].ticket.arrival())
        });
        let base = running.get(project).copied().unwrap_or(0);
        for (n, i) in members.into_iter().enumerate() {
            turns[i] = base + n;
        }
    }
    turns
}
