//! The plan as one process reads the queue: the waiters with their holds, and the limits of the
//! cgroups above each read now.

use super::{Bound, HoldBy, Limits, Machine, Plan, Scan, Ticket, Waiter, now_ms};
use crate::machine;
use crate::schedule;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Why `t` asks for more memory than a cgroup above it may ever hold, or `None`.
pub(super) fn above_bound(t: &Ticket) -> fast_gate_diag::Result<Option<String>> {
    for dir in &t.bounds {
        if let Some(m) = machine::cgroup::memory(dir)?
            && t.ask.memory > m.max
        {
            return Ok(Some(format!(
                "it needs {}, and the cgroup {} above it holds at most {}",
                crate::bytes(t.ask.memory),
                dir.display(),
                crate::bytes(m.max)
            )));
        }
    }
    Ok(None)
}

/// Reads the limit of every cgroup the tickets name, once each.
fn read_bounds(tickets: &[Ticket]) -> BTreeMap<PathBuf, Option<Bound>> {
    let mut read = BTreeMap::new();
    for dir in tickets.iter().flat_map(|t| &t.bounds) {
        if read.contains_key(dir) {
            continue;
        }
        let bound = match machine::cgroup::memory(dir) {
            Ok(None) => None,
            Ok(Some(m)) => Some(Bound {
                dir: dir.clone(),
                read: Ok(m),
            }),
            Err(d) => Some(Bound {
                dir: dir.clone(),
                read: Err(d.cause.clone()),
            }),
        };
        read.insert(dir.clone(), bound);
    }
    read
}

/// The plan for the queue as `scan` read it, with `tickets` waiting, the holds applied, and each
/// project's last grant as `served` holds it.
pub fn plan(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
    served: &BTreeMap<String, u64>,
) -> fast_gate_diag::Result<Plan> {
    let budget = limits.budget(machine)?;
    let bounds = read_bounds(&tickets);
    let waiters: Vec<Waiter> = tickets
        .into_iter()
        .map(|ticket| {
            let held = if scan.holds.runs.contains(&ticket.run) {
                Some(HoldBy::Run)
            } else if scan.holds.projects.contains(&ticket.who.project) {
                Some(HoldBy::Project)
            } else {
                None
            };
            let bounds = ticket
                .bounds
                .iter()
                .filter_map(|d| bounds.get(d).cloned().flatten())
                .collect();
            let served_ms = served.get(&ticket.who.project).copied().unwrap_or(0);
            Waiter {
                ticket,
                held,
                bounds,
                served_ms,
            }
        })
        .collect();
    Ok(schedule::plan(
        &budget,
        machine,
        &scan.leases,
        &waiters,
        now_ms(),
    ))
}
