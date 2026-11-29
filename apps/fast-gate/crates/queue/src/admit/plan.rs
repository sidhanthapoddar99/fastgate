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

/// The budget this admitter plans with: its own, kept to the strictest reserve of every live lease.
pub(crate) fn budget(
    limits: &Limits,
    machine: &Machine,
    leases: &[schedule::Live],
) -> fast_gate_diag::Result<crate::model::Budget> {
    let own = limits.budget(machine)?;
    Ok(own.strictest(leases.iter().filter_map(|l| l.lease.kept.as_ref())))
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
    let budget = budget(limits, machine, &scan.leases)?;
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

#[cfg(test)]
mod tests {
    use super::super::{Probe, Queue, Request};
    use crate::machine::Machine;
    use crate::model::{Amount, Ask, Cap, Class, Priority, RunId};
    use crate::{Store, Wait};
    use fast_gate_diag::codes::queue as code;
    use std::path::Path;
    use std::time::Duration;

    const GIB: u64 = 1 << 30;

    fn queue(dir: &Path, reserve_cpu: u64) -> Queue {
        let limits = super::Limits {
            reserve_cpu: Amount::Count(reserve_cpu),
            reserve_memory: Amount::Count(0),
            memory_floor: Amount::Count(1),
            edit_lane: 0,
            starve_after: Duration::from_secs(600),
        };
        let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
        q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
        q
    }

    fn request(run: &str, threads: u32, dir: &Path) -> Request {
        Request {
            run: RunId::new(run).expect("id"),
            project: "p".into(),
            worktree: dir.to_path_buf(),
            target: "t".into(),
            class: Class::Suite,
            priority: Priority::Normal,
            ask: Ask {
                threads_min: threads,
                threads_max: threads,
                memory: GIB,
                slots: Default::default(),
                locks: Default::default(),
                alone: false,
            },
            cap: Cap::default(),
        }
    }

    #[test]
    fn a_lease_with_a_stricter_reserve_holds_back_an_admitter_with_a_laxer_one() {
        let dir = tempfile::tempdir().expect("temp");
        let strict = queue(dir.path(), 6);
        let lax = queue(dir.path(), 0);
        let held = strict.admit(request("strict", 1, dir.path()), Wait::No, &mut |_| {});
        let held = held.expect("1 of the 2 threads its reserve leaves");
        let refused = lax.admit(request("lax", 4, dir.path()), Wait::No, &mut |_| {});
        let refused = refused.expect_err("the strict lease keeps 6 of 8 threads free");
        assert_eq!(refused.code.id, code::WOULD_WAIT.id, "{refused:?}");
        let snap = lax.snapshot().expect("a snapshot");
        assert_eq!((snap.budget.threads, snap.budget.reserve_threads), (2, 6));
        // A lease from a version that recorded no reserve keeps only its grant.
        let path = strict.store.lease_path(&RunId::new("strict").expect("id"));
        let mut old: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("the lease")).expect("JSON");
        old.as_object_mut().expect("an object").remove("kept");
        std::fs::write(&path, serde_json::to_vec(&old).expect("JSON")).expect("rewritten");
        let started = lax.admit(request("lax", 4, dir.path()), Wait::No, &mut |_| {});
        started.expect("7 of 8 threads are free under the laxer reserve");
        drop(held);
    }
}
