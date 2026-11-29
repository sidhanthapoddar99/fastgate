//! The plan as one process reads the queue: the waiters with their holds, and the limits of the
//! cgroups above each read now.

use super::{Bound, HoldBy, Limits, Machine, Plan, RunId, Scan, Ticket, Waiter, now_ms};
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
    plan_for(limits, machine, scan, tickets, served, None)
}

/// As above, but the caller must know its own bounds even if its ticket is held.
pub(super) fn plan_for(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
    served: &BTreeMap<String, u64>,
    caller: Option<&RunId>,
) -> fast_gate_diag::Result<Plan> {
    let budget = budget(limits, machine, &scan.leases)?;
    let bounds = read_bounds(&tickets);
    if let Some(ticket) = tickets.iter().find(|t| Some(&t.run) == caller) {
        check_planning_bounds(ticket, &bounds)?;
    }
    let mut refused = Vec::new();
    let mut waiters = Vec::new();
    for mut ticket in tickets {
        let own = caller == Some(&ticket.run);
        let run = ticket.run.clone();
        if caller.is_some() && !own && ticket.policy.is_none() {
            continue;
        }
        ticket = match super::within::project_claim(ticket, scan) {
            Ok(t) => t,
            Err(d) if own => return Err(d),
            Err(d) => {
                let reason = schedule::Reason::Unprobed { why: d.cause };
                refused.push((run, super::Verdict::Waits { reason, place: 0 }));
                continue;
            }
        };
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
        waiters.push(Waiter {
            ticket,
            held,
            bounds,
            served_ms,
        });
    }
    reject_crossed_shares(limits, machine, &waiters, caller)?;
    let mut plan = schedule::plan(&budget, machine, &scan.leases, &waiters, now_ms());
    plan.entries.extend(refused);
    Ok(plan)
}

fn reject_crossed_shares(
    limits: &Limits,
    machine: &Machine,
    waiters: &[Waiter],
    caller: Option<&RunId>,
) -> fast_gate_diag::Result<()> {
    let Some(own) = waiters
        .iter()
        .find(|w| Some(&w.ticket.run) == caller && w.held.is_none())
    else {
        return Ok(());
    };
    let budget = limits.budget(machine)?;
    if let Some(conflict) = schedule::pending_share_conflict(&own.ticket, &budget, machine, waiters)
    {
        return Err(fast_gate_diag::Diagnostic::error(
            &fast_gate_diag::codes::queue::NEVER_FITS,
            format!(
                "run {} cannot fit the combined waiting shares: {}",
                own.ticket.run,
                crate::view::reason_text(&conflict)
            ),
        )
        .into());
    }
    Ok(())
}

fn check_planning_bounds(
    ticket: &Ticket,
    bounds: &BTreeMap<PathBuf, Option<Bound>>,
) -> fast_gate_diag::Result<()> {
    use fast_gate_diag::{Diagnostic, codes::queue as code};
    for bound in ticket.bounds.iter().filter_map(|d| bounds.get(d)?.as_ref()) {
        let m = bound.read.as_ref().map_err(|why| {
            Diagnostic::error(
                &code::MACHINE_UNREADABLE,
                format!("run {}: {why}", ticket.run),
            )
        })?;
        if ticket.ask.memory > m.max {
            let why = format!(
                "run {} needs {}, and the cgroup {} above it holds at most {}",
                ticket.run,
                crate::bytes(ticket.ask.memory),
                bound.dir.display(),
                crate::bytes(m.max),
            );
            return Err(Box::new(Diagnostic::error(&code::NEVER_FITS, why)));
        }
    }
    Ok(())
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
            checkout_cap: Cap::default(),
        }
    }

    #[test]
    fn crossed_waiting_shares_refuse_instead_of_waiting_with_no_live_grant() {
        let dir = tempfile::tempdir().expect("temporary queue");
        let queue = queue(dir.path(), 0);
        let machine = queue.machine().expect("machine");
        let mut cpu = request("cpu", 2, &dir.path().join("cpu"));
        cpu.cap.threads = Some(2);
        cpu.ask.memory = 4 * GIB;
        let mut memory = request("memory", 4, &dir.path().join("memory"));
        memory.cap.memory = Some(2 * GIB);
        let tickets = vec![
            queue.ticket(cpu, None).expect("fits alone"),
            queue.ticket(memory, None).expect("fits alone"),
        ];
        let scan = super::Scan::default();
        for ticket in &tickets {
            let refused = super::plan_for(
                &queue.limits,
                &machine,
                &scan,
                tickets.clone(),
                &Default::default(),
                Some(&ticket.run),
            )
            .expect_err("waiting could never free a conflicting published cap");
            assert_eq!(refused.code.id, code::NEVER_FITS.id);
            assert!(refused.cause.contains("combined waiting shares"));
            let plan = super::plan_for(
                &queue.limits,
                &machine,
                &scan,
                vec![ticket.clone()],
                &Default::default(),
                Some(&ticket.run),
            )
            .expect("a remaining ticket can start");
            assert!(matches!(
                plan.verdict(&ticket.run),
                Some(super::super::Verdict::Granted { .. })
            ));
        }
    }

    #[test]
    fn a_failed_planning_read_of_the_callers_bound_is_an_error_even_when_held() {
        use crate::model::Ticket;
        let dir = tempfile::tempdir().expect("temp");
        let q = queue(dir.path(), 0);
        let bound = dir.path().join("caller");
        std::fs::create_dir(&bound).expect("cgroup");
        std::fs::write(bound.join("memory.max"), "4294967296").expect("limit");
        std::fs::write(bound.join("memory.current"), "0").expect("usage");
        let stat = bound.join("memory.stat");
        std::fs::write(&stat, "inactive_file 0").expect("cache");
        let mut ticket: Ticket = q
            .ticket(request("r", 1, dir.path()), None)
            .expect("registered");
        ticket.bounds.push(bound);
        assert!(super::above_bound(&ticket).expect("first read").is_none());
        std::fs::remove_file(stat).expect("the second read fails");
        let mut scan = super::Scan::default();
        scan.holds.runs.insert(ticket.run.clone());
        let run = ticket.run.clone();
        let diagnostic = super::plan_for(
            &q.limits,
            &q.machine().expect("machine"),
            &scan,
            vec![ticket],
            &Default::default(),
            Some(&run),
        )
        .expect_err("a failed observation cannot turn into a wait");
        assert_eq!(diagnostic.code.id, code::MACHINE_UNREADABLE.id);
        assert!(diagnostic.cause.contains("memory.stat"));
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
