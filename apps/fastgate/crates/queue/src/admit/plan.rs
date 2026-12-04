//! The plan as one process reads the queue: the waiters with their holds, and the limits of the
//! cgroups above each read now.

use super::{Bound, HoldBy, Limits, Machine, Plan, RunId, Scan, Ticket, Waiter, now_ms};
use crate::machine;
use crate::schedule;
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Why `t` asks for more memory than a cgroup above it may ever hold, or `None`.
pub(super) fn above_bound(t: &Ticket) -> fastgate_diag::Result<Option<String>> {
    for dir in &t.bounds {
        if let Some(max) = machine::cgroup::memory_max(dir)?
            && t.ask.memory > max
        {
            return Ok(Some(format!(
                "it needs {}, and the cgroup {} above it holds at most {}",
                crate::bytes(t.ask.memory),
                dir.display(),
                crate::bytes(max)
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
) -> fastgate_diag::Result<crate::model::Budget> {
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
) -> fastgate_diag::Result<Plan> {
    let disk =
        crate::disk::ProbeSet::observe(tickets.iter().filter_map(|ticket| ticket.disk.as_ref()));
    plan_observed(limits, machine, scan, tickets, served, &disk)
}

pub(crate) fn plan_observed(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
    served: &BTreeMap<String, u64>,
    disk: &crate::disk::ProbeSet,
) -> fastgate_diag::Result<Plan> {
    plan_for(limits, machine, scan, tickets, served, None, disk)
}

/// As above, but the caller must know its own bounds even if its ticket is held.
pub(super) fn plan_for(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
    served: &BTreeMap<String, u64>,
    caller: Option<&RunId>,
    disk: &crate::disk::ProbeSet,
) -> fastgate_diag::Result<Plan> {
    let budget = budget(limits, machine, &scan.leases)?;
    plan_budget(&budget, machine, scan, tickets, served, caller, disk)
}

pub(crate) fn plan_budget(
    budget: &crate::model::Budget,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
    served: &BTreeMap<String, u64>,
    caller: Option<&RunId>,
    disk: &crate::disk::ProbeSet,
) -> fastgate_diag::Result<Plan> {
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
        if (held.is_none() || own)
            && let Some(reason) = ticket.disk.as_ref().and_then(|policy| {
                disk.blockages_with(std::iter::once(policy), &scan.disk_reserves)
            })
        {
            if own && let Some(error) = crate::disk::unusable(&reason) {
                return Err(error);
            }
            if held.is_none() {
                refused.push((run, super::Verdict::Waits { reason, place: 0 }));
                continue;
            }
        }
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
    reject_crossed_shares(budget, machine, &waiters, caller)?;
    let charged: Vec<_> = scan.charged_leases().cloned().collect();
    let mut plan = schedule::plan_with_child_rooms(
        budget,
        machine,
        &charged,
        &waiters,
        now_ms(),
        &scan.output_debits,
        &scan.child_rooms,
    );
    plan.entries.extend(refused);
    Ok(plan)
}

fn reject_crossed_shares(
    budget: &crate::model::Budget,
    machine: &Machine,
    waiters: &[Waiter],
    caller: Option<&RunId>,
) -> fastgate_diag::Result<()> {
    let Some(own) = waiters
        .iter()
        .find(|w| Some(&w.ticket.run) == caller && w.held.is_none())
    else {
        return Ok(());
    };
    if let Some(conflict) = schedule::pending_share_conflict(&own.ticket, budget, machine, waiters)
    {
        return Err(fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::queue::NEVER_FITS,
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
) -> fastgate_diag::Result<()> {
    use fastgate_diag::{Diagnostic, codes::queue as code};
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
    use fastgate_diag::codes::queue as code;
    use std::path::Path;
    use std::time::Duration;

    const GIB: u64 = 1 << 30;

    fn queue(dir: &Path, reserve_cpu: u64) -> Queue {
        let limits = super::Limits {
            reserve_cpu: Amount::Count(reserve_cpu),
            reserve_memory: Some(Amount::Count(0)),
            memory_floor: Amount::Count(1),
            disk_floor: Amount::Count(0),
            sweep_all_incremental: false,
            edit_lane: 0,
            starve_after: Duration::from_secs(600),
        };
        let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
        q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
        q.cgroups.clear();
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
                temp: None,
                slots: Default::default(),
                locks: Default::default(),
                alone: false,
            },
            cap: Cap::default(),
            expected_ms: None,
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
                &crate::disk::ProbeSet::default(),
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
                &crate::disk::ProbeSet::default(),
            )
            .expect("a remaining ticket can start");
            assert!(matches!(
                plan.verdict(&ticket.run),
                Some(super::super::Verdict::Granted { .. })
            ));
        }
    }

    #[test]
    fn an_idle_build_cache_is_reclaimed_before_the_waiting_grant() {
        let dir = crate::builds::fixture_tmpfs();
        let checkout = dir.path().join("checkout");
        std::fs::create_dir(&checkout).expect("checkout");
        let mut queue = queue(dir.path(), 0);
        let pinned_path = dir.path().join("live");
        std::fs::create_dir(&pinned_path).expect("active checkout");
        let cache = crate::builds::fixture_cache(&queue.store, &checkout);
        let active = crate::builds::fixture_cache(&queue.store, &pinned_path);
        let cold = cache.directory().join("idle");
        let live = active.directory().join("keep");
        std::fs::write(&cold, [1; 8192]).expect("retained RAM");
        std::fs::write(&live, [1; 8192]).expect("active RAM");
        drop(cache);
        let ticket = queue
            .ticket(request("waiting", 1, &checkout), None)
            .expect("ticket");
        let store = queue.store.clone();
        let mut planned = || {
            let admission = store.admission().expect("admission");
            let room = if cold.exists() {
                GIB - 4095
            } else {
                GIB + 8192
            };
            queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, room));
            let (_, plan) = queue
                .plan_with(&admission, &ticket, &crate::disk::ProbeSet::default())
                .expect("read MemAvailable");
            admission.release().expect("release before reclaim");
            plan
        };
        let initial = planned();
        let short = super::super::cache_shortfall(initial.verdict(&ticket.run).expect("verdict"));
        assert!(crate::builds::idle_for_admission(&store, short));
        let plan = planned();
        assert!(matches!(
            plan.verdict(&ticket.run),
            Some(super::schedule::Verdict::Granted { .. })
        ));
        assert!(live.is_file());
        assert!(!cold.exists());
    }

    #[test]
    fn an_impossible_disk_floor_fails_before_the_ordinary_wait() {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), 0);
        queue.limits.disk_floor = Amount::Count(u64::MAX);
        let request = request("disk-blocked", 1, Path::new("/"));
        let blocked = queue
            .admit(request, Wait::yes(), &mut |_| {
                panic!("an impossible floor cannot become attainable");
            })
            .expect_err("impossible disk floor");
        assert_eq!(blocked.code.id, code::NEVER_FITS.id);
        assert!(blocked.cause.contains("disk floor") && blocked.cause.contains("capacity"));
    }

    #[test]
    fn an_unprovable_disk_destination_returns_once_with_its_reason() {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), 0);
        queue.limits.disk_floor = Amount::Count(1);
        let output = dir.path().join("unavailable-output");
        std::os::unix::fs::symlink(dir.path().join("missing"), &output)
            .expect("missing mount path");
        queue.disk_paths.push(output);
        let error = queue
            .admit(request("unknown", 1, dir.path()), Wait::yes(), &mut |_| {
                panic!("unknown disk returns once");
            })
            .expect_err("unavailable disk");
        assert_eq!(error.code.id, code::MACHINE_UNREADABLE.id);
        assert!(error.cause.contains("unavailable-output"), "{error:?}");
    }

    #[test]
    fn a_temporary_shortage_cannot_hide_a_later_permanent_disk_fault() {
        use crate::disk::{Policy, ProbeSet, Space};
        let dir = tempfile::tempdir().expect("queue");
        let q = queue(dir.path(), 0);
        let first = dir.path().join("a-temporary");
        let second = dir.path().join("z-permanent");
        let floor = Amount::Count(75);
        let mut ticket = q
            .ticket(request("two-volumes", 1, dir.path()), None)
            .expect("ticket");
        ticket.disk = Policy::new(floor, [first.clone(), second.clone()]).expect("policy");
        let temporary = Space {
            path: first.clone(),
            filesystem_device: 1,
            total: 100,
            user_capacity_ceiling: 100,
            available: 25,
            floor: 0,
        };
        let reserved = Space {
            path: second.clone(),
            filesystem_device: 2,
            total: 100,
            user_capacity_ceiling: 60,
            available: 25,
            floor: 0,
        };
        let scan = super::Scan::default();
        let machine = q.machine().expect("machine");
        for (fault, expected) in [
            (Ok(Some(reserved)), code::NEVER_FITS.id),
            (
                Err("this volume cannot be read".into()),
                code::MACHINE_UNREADABLE.id,
            ),
        ] {
            let evidence = ProbeSet::fixture([
                (first.clone(), Ok(Some(temporary.clone()))),
                (second.clone(), fault),
            ]);
            let error = super::plan_for(
                &q.limits,
                &machine,
                &scan,
                vec![ticket.clone()],
                &Default::default(),
                Some(&ticket.run),
                &evidence,
            )
            .expect_err("ordinary admission must fail before waiting");
            assert_eq!(error.code.id, expected);
            assert!(
                error.cause.contains("a-temporary") && error.cause.contains("z-permanent"),
                "{error:?}"
            );
        }
    }

    #[test]
    fn a_waiting_disk_ticket_is_rechecked_without_charging_a_lease() {
        let dir = tempfile::tempdir().expect("temp");
        let mut q = queue(dir.path(), 0);
        q.limits.disk_floor = Amount::Count(1);
        let output = dir.path().join("output");
        let missing = dir.path().join("missing");
        std::os::unix::fs::symlink(&missing, &output).expect("output link");
        q.disk_paths.push(output);
        let ticket = q
            .ticket(request("waiting", 1, dir.path()), None)
            .expect("ticket");
        let run = ticket.run.clone();
        let scan = super::Scan::default();
        let machine = q.machine().expect("machine");
        let before = super::plan(
            &q.limits,
            &machine,
            &scan,
            vec![ticket.clone()],
            &Default::default(),
        )
        .expect("queue plan");
        assert!(matches!(
            before.verdict(&run),
            Some(super::schedule::Verdict::Waits {
                reason: super::schedule::Reason::DiskUnknown { .. },
                ..
            })
        ));
        std::fs::create_dir(missing).expect("output filesystem became accessible");
        let after = super::plan(
            &q.limits,
            &machine,
            &scan,
            vec![ticket],
            &Default::default(),
        )
        .expect("queue plan");
        assert!(matches!(
            after.verdict(&run),
            Some(super::schedule::Verdict::Granted { .. })
        ));
    }

    #[test]
    fn two_stalled_peer_paths_cannot_take_the_next_poll_from_a_healthy_waiter() {
        use std::collections::BTreeSet;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Condvar, Mutex, mpsc};
        use std::time::Instant;

        let dir = tempfile::tempdir().expect("queue");
        let mut healthy = queue(dir.path(), 0);
        let cpu = healthy
            .admit(request("cpu-holder", 8, dir.path()), Wait::No, &mut |_| {})
            .expect("all CPU is leased");
        healthy.limits.disk_floor = Amount::Count(1);
        let local = dir.path().join("healthy-output");
        healthy.disk_paths.push(local.clone());

        // Publish a live peer ticket without starting its caller. The healthy caller supplies
        // both speculative reads for that ticket on its first poll.
        let mut peer = healthy.clone();
        let mount = dir.path().join("stalled-mount");
        let paths = [mount.join("one"), mount.join("two")];
        peer.disk_paths = paths.to_vec();
        let lock = peer.store.admission().expect("account lock");
        let mut ticket = peer
            .ticket(request("stalled-peer", 1, dir.path()), None)
            .expect("peer ticket");
        ticket.seq = peer.store.next_seq(&lock).expect("sequence");
        ticket.registered_tick = Some(crate::model::boot_ms());
        ticket.asked_at_ms = crate::model::now_ms();
        let _ticket = peer.store.write_ticket(&lock, &ticket).expect("live peer");
        drop(lock);

        let ended = Arc::new((Mutex::new(false), Condvar::new()));
        let stop = Arc::clone(&ended);
        let reads = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&reads);
        let (started, saw) = mpsc::sync_channel(2);
        let _hook = crate::disk::test_probe::install(
            [paths[0].clone(), paths[1].clone(), local.clone()].to_vec(),
            move |path| {
                if path == local {
                    seen.fetch_add(1, Ordering::SeqCst);
                    return;
                }
                let _ = started.try_send(path.to_path_buf());
                let _ = stop
                    .1
                    .wait_timeout_while(
                        stop.0.lock().expect("stop flag"),
                        Duration::from_secs(4),
                        |ended| !*ended,
                    )
                    .expect("finish peer probes");
            },
        );
        std::thread::scope(|thread| {
            let (notify, first_poll) = mpsc::sync_channel(1);
            let admit = thread.spawn(|| {
                let mut notify = Some(notify);
                crate::bounded_io::within(
                    Some(Instant::now() + Duration::from_millis(1500)),
                    || {
                        healthy.admit(
                            request("healthy", 1, dir.path()),
                            Wait::yes(),
                            &mut |verdict| {
                                if let Some(notify) = notify.take() {
                                    notify.send(verdict.clone()).expect("first poll");
                                }
                            },
                        )
                    },
                )
            });
            let stalled: BTreeSet<_> = (0..2)
                .map(|_| {
                    saw.recv_timeout(Duration::from_secs(2))
                        .expect("peer probe started")
                })
                .collect();
            assert_eq!(stalled, BTreeSet::from(paths));
            let wait = first_poll
                .recv_timeout(Duration::from_secs(2))
                .expect("healthy first poll");
            assert!(
                matches!(
                    wait,
                    super::schedule::Verdict::Waits {
                        reason: super::schedule::Reason::Threads { .. },
                        ..
                    }
                ),
                "{wait:?}"
            );
            let earlier = reads.load(Ordering::SeqCst);
            cpu.release()
                .expect("free CPU while both reads are stalled");
            let result = admit.join().expect("healthy observer");
            *ended.0.lock().expect("stop flag") = true;
            ended.1.notify_all();
            assert!(
                reads.load(Ordering::SeqCst) > earlier,
                "second poll must read fresh evidence"
            );
            assert_eq!(
                result
                    .expect("unrelated admission completed")
                    .run()
                    .as_str(),
                "healthy"
            );
        });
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
            &crate::disk::ProbeSet::default(),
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
