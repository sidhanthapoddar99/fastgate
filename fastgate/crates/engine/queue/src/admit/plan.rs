//! The queue plan from each reader's view of the waiters and their cgroup limits.

mod limits;
pub(crate) use limits::above as bounds_above;

use super::{Bound, Limits, Machine, Plan, RunId, Scan, Ticket, Waiter};
use crate::machine;
use fastgate_schedule::schedule::{self, Patience};
use limits::Read;

/// Why `t` asks for more memory than a cgroup above it may ever hold, or `None`.
pub(super) fn above_bound(t: &Ticket) -> fastgate_diag::Result<Option<String>> {
    for dir in &t.bounds {
        if let Some(max) = machine::cgroup::memory_max(dir)?
            && t.ask.memory > max
        {
            return Ok(Some(format!(
                "it needs {}, and the cgroup {} above it holds at most {}",
                fastgate_base::format::bytes(t.ask.memory),
                dir.display(),
                fastgate_base::format::bytes(max)
            )));
        }
    }
    Ok(None)
}

/// The budget this admitter plans with: its own, kept to the strictest reserve of every live lease.
pub(crate) fn budget(
    limits: &Limits,
    machine: &Machine,
    leases: &[schedule::Live],
) -> fastgate_diag::Result<fastgate_schedule::model::Budget> {
    let own = limits.budget(machine)?;
    Ok(own.strictest(leases.iter().filter_map(|l| l.lease.kept.as_ref())))
}

/// The plan for the queue as `scan` read it, with `tickets` waiting.
pub fn plan(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
) -> fastgate_diag::Result<Plan> {
    let disk =
        crate::disk::ProbeSet::observe(tickets.iter().filter_map(|ticket| ticket.disk.as_ref()));
    plan_observed(limits, machine, scan, tickets, &disk)
}

/// An idle build folder can return its bytes. Size the plan as if it already
/// had, without changing the real pressure check or reading the catalogue
/// when the host has room for every grant in the budget.
pub(super) fn for_growth(
    machine: &Machine,
    budget: &fastgate_schedule::model::Budget,
    idle: impl FnOnce() -> u64,
) -> Machine {
    let mut sizing = machine.clone();
    let useful = budget.memory.saturating_add(budget.floor);
    if machine.memory_available < useful && machine.stalls().is_none() {
        sizing.memory_available = machine
            .memory_available
            .saturating_add(idle())
            .min(machine.memory_total);
    }
    sizing
}

pub(crate) fn plan_observed(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
    disk: &crate::disk::ProbeSet,
) -> fastgate_diag::Result<Plan> {
    plan_for(limits, machine, scan, tickets, None, disk)
}

/// The run that plans for its own grant, and how long it still waits for a better width.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Caller<'a> {
    pub(crate) run: &'a RunId,
    pub(crate) patience: Patience,
}

impl<'a> Caller<'a> {
    /// A caller that waits for its turn and was offered no thread yet.
    pub(crate) fn waiting(run: &'a RunId) -> Self {
        Self {
            run,
            patience: Patience::Since(0),
        }
    }
}

/// Check the caller's cgroup bounds before it plans.
pub(super) fn plan_for(
    limits: &Limits,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
    caller: Option<Caller<'_>>,
    disk: &crate::disk::ProbeSet,
) -> fastgate_diag::Result<Plan> {
    let budget = budget(limits, machine, &scan.leases)?;
    plan_budget(&budget, machine, scan, tickets, caller, disk)
}

pub(crate) fn plan_budget(
    budget: &fastgate_schedule::model::Budget,
    machine: &Machine,
    scan: &Scan,
    tickets: Vec<Ticket>,
    caller: Option<Caller<'_>>,
    disk: &crate::disk::ProbeSet,
) -> fastgate_diag::Result<Plan> {
    let mut charged: Vec<_> = scan.charged_leases().cloned().collect();
    let bounds = limits::beside(&tickets, &mut charged);
    let patience = caller.map_or(Patience::Its, |c| c.patience);
    let caller = caller.map(|c| c.run);
    if let Some(ticket) = tickets.iter().find(|t| Some(&t.run) == caller) {
        check_planning_bounds(ticket, &bounds)?;
    }
    let mut refused = Vec::new();
    let mut waiters = Vec::new();
    let boot_ms = crate::clock::boot_ms();
    for mut ticket in tickets {
        ticket.lapse(boot_ms);
        let own = caller == Some(&ticket.run);
        let run = ticket.run.clone();
        ticket = match super::within::project_claim(ticket, scan) {
            Ok(t) => t,
            Err(d) if own => return Err(d),
            Err(d) => {
                let reason = schedule::Reason::Unprobed { why: d.cause };
                refused.push((run, super::Verdict::Waits { reason, place: 0 }));
                continue;
            }
        };
        if let Some(reason) = disk.holding(&ticket) {
            if own && let Some(error) = crate::disk::stopped::unusable(&reason) {
                return Err(error.boxed());
            }
            refused.push((run, super::Verdict::Waits { reason, place: 0 }));
            continue;
        }
        // Only the planning copy starts narrower. The lease keeps the original ceiling
        // so it can grow when the next jobs become ready.
        if let Some(first) = ticket.ask.grow.and_then(|growth| growth.first_threads)
            && ticket.parent.is_none()
            && !ticket.explicit_share()
            && ticket.ask.slots.is_empty()
            && !ticket.ask.alone
        {
            let ask = &mut ticket.ask;
            ask.threads_max = ask.threads_max.min(first.max(ask.threads_min));
        }
        let bounds = ticket
            .bounds
            .iter()
            .filter_map(|d| bounds.get(d).cloned().flatten())
            .collect();
        waiters.push(Waiter {
            ticket,
            bounds,
            patience: if own { patience } else { Patience::Its },
        });
    }
    reject_crossed_shares(budget, machine, &waiters, caller)?;
    let mut plan = schedule::plan_with_child_rooms(
        budget,
        machine,
        &charged,
        &waiters,
        boot_ms,
        &scan.child_rooms,
    );
    plan.entries.extend(refused);
    Ok(plan)
}

fn reject_crossed_shares(
    budget: &fastgate_schedule::model::Budget,
    machine: &Machine,
    waiters: &[Waiter],
    caller: Option<&RunId>,
) -> fastgate_diag::Result<()> {
    let Some(own) = waiters.iter().find(|w| Some(&w.ticket.run) == caller) else {
        return Ok(());
    };
    if let Some(conflict) = schedule::pending_share_conflict(&own.ticket, budget, machine, waiters)
    {
        return Err(fastgate_diag::Diagnostic::error(
            &fastgate_diag::codes::queue::NEVER_FITS,
            format!(
                "run {} cannot fit the combined waiting shares: {}",
                own.ticket.run,
                fastgate_schedule::reason::reason_text(&conflict)
            ),
        )
        .into());
    }
    Ok(())
}

fn check_planning_bounds(ticket: &Ticket, bounds: &Read) -> fastgate_diag::Result<()> {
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
                fastgate_base::format::bytes(ticket.ask.memory),
                bound.dir.display(),
                fastgate_base::format::bytes(m.max),
            );
            return Err(Box::new(Diagnostic::error(&code::NEVER_FITS, why)));
        }
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::{Probe, Queue, Request};
    use crate::Store;
    use fastgate_base::RunId;
    use fastgate_base::amount::{Amount, DiskFloor};
    use fastgate_diag::codes::queue as code;
    use fastgate_schedule::model::Machine;
    use fastgate_schedule::schedule;
    use fastgate_schedule::{Limits, Wait};
    use std::path::Path;
    use std::time::{Duration, Instant};

    const GIB: u64 = 1 << 30;

    fn queue(dir: &Path, reserve_cpu: u64) -> Queue {
        let limits = super::Limits {
            reserve_cpu: Amount::Count(reserve_cpu),
            ..super::Limits::fixture(1)
        };
        let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
        q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
        q.cgroups.clear();
        q
    }

    #[test]
    fn a_short_run_can_use_returned_threads_but_not_the_memory() {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), 0);
        queue.application = super::super::Application::Run;
        let admit = |run, threads, memory| {
            queue.admit(
                Request::fixture(run, threads, memory),
                Wait::No,
                &mut |_| {},
            )
        };
        let long = admit("long", 8, 32 * GIB).expect("full width");
        assert!(admit("early", 1, GIB).is_err());
        long.narrow(2).expect("return 6 threads");
        long.narrow(4).expect("cannot widen the charge");
        assert!(admit("too-wide", 7, GIB).is_err());
        assert!(admit("too-big", 1, 40 * GIB).is_err());
        let short = admit("short", 6, GIB).expect("use the returned width");
        assert_eq!(short.threads(), 6);
        assert_eq!(long.threads(), 8, "the original grant stays intact");
        assert!(admit("extra", 1, GIB).is_err());
    }

    fn request(run: &str, threads: u32, dir: &Path) -> Request {
        crate::ticket::fixture(RunId::new(run).expect("id"), dir, "p", "t", threads, GIB)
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
                Some(super::Caller::waiting(&ticket.run)),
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
                Some(super::Caller::waiting(&ticket.run)),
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
    fn an_idle_cache_cannot_shrink_the_offer_for_another_build() {
        let temp = crate::builds::fixture_tmpfs();
        let path = temp.path();
        let store = Store::at(&path.join("queue")).expect("private queue");
        let mut queue = Queue::new(store, Limits::fixture(0));
        queue.scopes = false;
        queue.cgroups.clear();
        let start = |total, available, name: &str| {
            let mut queue = queue.clone();
            queue.probe = Probe::Fixed(Machine::fixed(8, total, available));
            let id = RunId::new(name).expect("run");
            let mut ask = crate::ticket::fixture(id, path, "p", "t", 8, 4 * GIB);
            ask.ask.grow = Some(fastgate_schedule::model::Growth {
                per_thread: 2 * GIB,
                most: 24 * GIB,
                ..Default::default()
            });
            let lease = queue.admit(ask, Wait::No, &mut |_| {}).expect("grant");
            (lease.threads(), lease.memory())
        };
        let plain = start(24 * GIB, 24 * GIB, "plain");
        assert_eq!(plain, (8, 16 * GIB));
        let file = crate::builds::fixture_idle(&queue.store, path, 8192);
        assert_eq!(start(24 * GIB, 24 * GIB - 8192, "again"), plain);
        assert!(file.is_file(), "the grant fits without evicting");
        // This probe keeps reporting the same shortage after eviction. A stale estimate
        // must never authorize the extra bytes, even when the idle folder really went away.
        let short = 8 * GIB - 4096;
        assert_eq!(start(8 * GIB, short, "tight"), (8, short));
        assert!(!file.exists(), "the full offer needed the idle space");
    }

    #[test]
    fn slice_cache_keeps_builds_until_the_stats_account_for_the_shortfall() {
        let dir = crate::builds::fixture_tmpfs();
        let mut q = queue(dir.path(), 0);
        q.scopes = false;
        let parent = dir.path().join("limited.slice");
        std::fs::create_dir(&parent).unwrap();
        std::fs::write(parent.join("memory.max"), (2 * GIB).to_string()).unwrap();
        std::fs::write(parent.join("memory.current"), (GIB + 4096).to_string()).unwrap();
        let stats = "anon 16384\nfile 65536\nshmem 65536\nkernel 16384\ninactive_file 0\n";
        std::fs::write(parent.join("memory.stat"), stats).unwrap();
        q.cgroups = vec![parent];
        let idle = crate::builds::fixture_idle(&q.store, dir.path(), 8192);
        let why = q.admit(request("waiting", 1, dir.path()), Wait::No, &mut |_| {});
        assert_eq!(why.unwrap_err().code.id, code::WOULD_WAIT.id);
        assert!(idle.exists());
    }

    #[test]
    fn slice_cache_shortfall_stops_after_one_idle_folder_that_freed_nothing() {
        let dir = crate::builds::fixture_tmpfs();
        let mut q = queue(dir.path(), 0);
        q.scopes = false;
        let parent = dir.path().join("small.slice");
        std::fs::create_dir(&parent).unwrap();
        std::fs::write(parent.join("memory.max"), (2 * GIB).to_string()).unwrap();
        std::fs::write(parent.join("memory.current"), (GIB + 12288).to_string()).unwrap();
        let stats = format!("anon {GIB}\nfile 65536\nshmem 65536\nkernel 0\ninactive_file 0\n");
        std::fs::write(parent.join("memory.stat"), stats).unwrap();
        q.cgroups = vec![parent.clone()];
        let checkout = |name| {
            let path = dir.path().join(name);
            std::fs::create_dir(&path).unwrap();
            path
        };
        let idle = ["first", "second", "third"]
            .map(|name| crate::builds::fixture_idle(&q.store, &checkout(name), 8192));
        let active = crate::builds::fixture_cache(&q.store, &checkout("active"));
        let pinned = active.directory().join("keep");
        std::fs::write(&pinned, [1; 8192]).unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        let waiting = super::super::WaitFor(Wait::Until(end), None);
        let req = request("waiting", 1, dir.path());
        let mut pending = q.publish(req, None, waiting).unwrap();
        for _ in 0..2 {
            let step = q.attempt(&mut pending, waiting).unwrap();
            assert!(matches!(step, super::super::pending::Step::Waits(..)));
            assert!(pinned.is_file());
            assert_eq!(idle.iter().filter(|file| file.exists()).count(), 2);
        }
        std::fs::write(parent.join("memory.current"), GIB.to_string()).unwrap();
        let step = q.attempt(&mut pending, waiting).unwrap();
        assert!(matches!(step, super::super::pending::Step::Granted(_)));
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
            let (_, plan, _, _) = queue
                .plan_with(
                    &admission,
                    &ticket,
                    (schedule::Patience::Since(0), false, false),
                    &crate::disk::ProbeSet::default(),
                )
                .expect("read MemAvailable");
            admission.release().expect("release before reclaim");
            plan
        };
        let initial = planned();
        let short = super::super::cache_shortfall(initial.verdict(&ticket.run).expect("verdict"));
        assert!(crate::builds::idle_for_admission(
            &store,
            short,
            None,
            None,
            &mut Default::default()
        ));
        let plan = planned();
        assert!(matches!(
            plan.verdict(&ticket.run),
            Some(super::schedule::Verdict::Granted { .. })
        ));
        assert!(live.is_file());
        assert!(!cold.exists());
    }

    #[test]
    fn only_a_run_of_its_own_measures_what_else_keeps_the_machine_busy() {
        let dir = tempfile::tempdir().expect("temporary queue");
        let mut queue = queue(dir.path(), 0);
        queue.probe = Probe::Live;
        let mut ticket = queue
            .ticket(request("own", 1, dir.path()), None)
            .expect("ticket");
        let measures = |ticket: &_| {
            let admission = queue.store.admission().expect("admission");
            let disk = crate::disk::ProbeSet::default();
            queue
                .plan_with(
                    &admission,
                    ticket,
                    (schedule::Patience::Since(0), false, false),
                    &disk,
                )
                .expect("a live machine");
            queue.store.root().join("cpu.json").exists()
        };
        let own = ticket.clone();
        ticket.parent = Some(fastgate_schedule::model::Registration {
            run: RunId::new("parent").expect("id"),
            seq: 1,
            ledger_root: None,
        });
        assert!(!measures(&ticket), "its parent's grant holds it");
        // Only a host with CPU counters keeps readings.
        assert_eq!(measures(&own), crate::machine::CPU_COUNTERS);
    }

    /// A nearly full disk under the tests must not decide which of them can start.
    #[test]
    fn a_private_queue_keeps_disk_space_free_only_when_its_limits_name_a_floor() {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), 0);
        for (named, kept) in [
            (DiskFloor::NORMAL, Amount::Count(1).into()),
            (Amount::Percent(99).into(), Amount::Percent(99).into()),
        ] {
            queue.limits.disk_floor = named;
            let policy = queue.disk_policy(dir.path()).expect("absolute paths");
            assert_eq!(policy.expect("a policy").floor(), kept, "{named:?}");
        }
    }

    #[test]
    fn an_impossible_disk_floor_fails_before_the_ordinary_wait() {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), 0);
        queue.limits.disk_floor = Amount::Count(u64::MAX).into();
        let request = request("disk-blocked", 1, Path::new("/"));
        let blocked = queue
            .admit(
                request,
                Wait::Until(Instant::now() + Duration::from_secs(600)),
                &mut |_| {
                    panic!("an impossible floor cannot become attainable");
                },
            )
            .expect_err("impossible disk floor");
        assert_eq!(blocked.code.id, code::NEVER_FITS.id);
        assert!(blocked.cause.contains("disk floor") && blocked.cause.contains("capacity"));
    }

    #[test]
    fn an_unprovable_disk_destination_returns_once_with_its_reason() {
        let dir = tempfile::tempdir().expect("temp");
        let mut queue = queue(dir.path(), 0);
        queue.limits.disk_floor = Amount::Count(1).into();
        let output = dir.path().join("unavailable-output");
        std::os::unix::fs::symlink(dir.path().join("missing"), &output)
            .expect("missing mount path");
        queue.disk_paths.push(output);
        let error = queue
            .admit(
                request("unknown", 1, dir.path()),
                Wait::Until(Instant::now() + Duration::from_secs(600)),
                &mut |_| {
                    panic!("unknown disk returns once");
                },
            )
            .expect_err("unavailable disk");
        assert_eq!(error.code.id, code::MACHINE_UNREADABLE.id);
        assert!(error.cause.contains("unavailable-output"), "{error:?}");
    }

    #[test]
    fn a_temporary_shortage_cannot_hide_a_later_permanent_disk_fault() {
        use crate::disk::{ProbeSet, Space, policy};
        let dir = tempfile::tempdir().expect("queue");
        let q = queue(dir.path(), 0);
        let first = dir.path().join("a-temporary");
        let second = dir.path().join("z-permanent");
        let floor = Amount::Count(75).into();
        let mut ticket = q
            .ticket(request("two-volumes", 1, dir.path()), None)
            .expect("ticket");
        ticket.disk = policy(floor, [first.clone(), second.clone()]).expect("policy");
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
                Some(super::Caller::waiting(&ticket.run)),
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
        q.limits.disk_floor = Amount::Count(1).into();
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
        let before =
            super::plan(&q.limits, &machine, &scan, vec![ticket.clone()]).expect("queue plan");
        assert!(matches!(
            before.verdict(&run),
            Some(super::schedule::Verdict::Waits {
                reason: super::schedule::Reason::DiskUnknown { .. },
                ..
            })
        ));
        std::fs::create_dir(missing).expect("output filesystem became accessible");
        let after = super::plan(&q.limits, &machine, &scan, vec![ticket]).expect("queue plan");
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

        let dir = tempfile::tempdir().expect("queue");
        let mut healthy = queue(dir.path(), 0);
        let cpu = healthy
            .admit(request("cpu-holder", 8, dir.path()), Wait::No, &mut |_| {})
            .expect("all CPU is leased");
        healthy.limits.disk_floor = Amount::Count(1).into();
        let local = dir.path().join("healthy-output");
        healthy.disk_paths.push(local.clone());

        // Publish a live peer ticket. The healthy caller probes both paths for it on its
        // first poll.
        let mut peer = healthy.clone();
        let mount = dir.path().join("stalled-mount");
        let paths = [mount.join("one"), mount.join("two")];
        peer.disk_paths = paths.to_vec();
        let lock = peer.store.admission().expect("account lock");
        let mut ticket = peer
            .ticket(request("stalled-peer", 1, dir.path()), None)
            .expect("peer ticket");
        ticket.seq = peer.store.next_seq(&lock).expect("sequence");
        ticket.registered_tick = crate::clock::boot_ms();
        ticket.asked_at_ms = fastgate_base::time::now_ms();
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
                fastgate_base::bounded_io::within(
                    Some(Instant::now() + Duration::from_millis(1500)),
                    || {
                        healthy.admit(
                            request("healthy", 1, dir.path()),
                            Wait::Until(Instant::now() + Duration::from_secs(600)),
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
    fn a_failed_planning_read_of_the_callers_bound_is_an_error() {
        use fastgate_schedule::model::Ticket;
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
        let scan = super::Scan::default();
        let run = ticket.run.clone();
        let diagnostic = super::plan_for(
            &q.limits,
            &q.machine().expect("machine"),
            &scan,
            vec![ticket],
            Some(super::Caller::waiting(&run)),
            &crate::disk::ProbeSet::default(),
        )
        .expect_err("a failed observation cannot turn into a wait");
        assert_eq!(diagnostic.code.id, code::MACHINE_UNREADABLE.id);
        assert!(diagnostic.cause.contains("memory.stat"));
    }

    #[test]
    fn run_reserve_is_private_even_while_a_stricter_caller_is_live() {
        let dir = tempfile::tempdir().unwrap();
        let mut changed = queue(dir.path(), 2);
        let ordinary = changed.clone();
        let mut limits = changed.limits;
        limits.reserve_cpu = Amount::Count(0);
        changed.override_reserve(limits);
        let wide = changed
            .admit(request("wide", 8, dir.path()), Wait::No, &mut |_| {})
            .unwrap();
        assert_eq!(wide.threads(), 8);
        drop(wide);
        assert!(
            ordinary
                .admit(request("wide", 8, dir.path()), Wait::No, &mut |_| {})
                .is_err()
        );
        limits.reserve_cpu = Amount::Count(6);
        limits.reserve_memory = Some(Amount::Count(32 * GIB));
        limits.memory_floor = Amount::Count(16 * GIB);
        changed.override_reserve(limits);
        let held = changed
            .admit(request("strict", 1, dir.path()), Wait::No, &mut |_| {})
            .unwrap();
        let watch = crate::launch::Watch::for_lease(held.record());
        assert_eq!(watch.floor, 16 * GIB);
        assert_eq!(held.record().grant.reserve.unwrap().floor, watch.floor);
        assert!(held.record().kept.unwrap().floor < watch.floor);
        let budget = ordinary.snapshot().unwrap().budget;
        assert_eq!(
            budget,
            ordinary
                .limits
                .budget(&ordinary.machine().unwrap())
                .unwrap()
        );
        let peer = ordinary
            .admit(request("peer", 5, dir.path()), Wait::No, &mut |_| {})
            .unwrap();
        assert_eq!(peer.threads() + held.threads(), 6);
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

    #[test]
    fn a_suite_that_will_not_wait_starts_on_the_last_thread_and_one_that_waits_holds_out() {
        let dir = tempfile::tempdir().expect("queue");
        let q = queue(dir.path(), 0);
        let holder = request("holder", 7, &dir.path().join("holder"));
        let held = q
            .admit(holder, Wait::No, &mut |_| {})
            .expect("seven threads");
        // A suite nothing has measured, of any width: the floor would hold it for 2 threads.
        let suite = |run: &str| {
            let mut suite = request(run, 8, &dir.path().join(run));
            suite.ask.threads_min = 1;
            suite
        };
        let now = q.admit(suite("now"), Wait::No, &mut |_| {});
        assert_eq!(now.expect("starts at once").threads(), 1);
        // One look at the queue, then its deadline: no part depends on how fast this machine is.
        let waits = |end| super::super::WaitFor(Wait::Until(end), None);
        let soon = waits(Instant::now() + Duration::from_secs(60));
        let mut patient = q.publish(suite("patient"), None, soon).expect("a ticket");
        let step = q.attempt(&mut patient, soon).expect("one look");
        assert!(matches!(step, super::super::pending::Step::Waits(..)));
        let over = waits(Instant::now());
        let Err(fault) = q.attempt(&mut patient, over) else {
            panic!("a deadline that has passed starts nothing");
        };
        assert_eq!(fault.code.id, code::COMMAND_NOT_RUN.id);
        assert!(
            fault.cause.contains("waits for 2 threads"),
            "{}",
            fault.cause
        );
        drop(held);
    }

    /// A run that must start or leave sooner than the longest wait for its floor does not end
    /// unstarted with a thread free.
    #[test]
    fn a_suite_whose_deadline_is_near_starts_on_what_it_is_offered() {
        let dir = tempfile::tempdir().expect("queue");
        let q = queue(dir.path(), 0);
        let held = q
            .admit(request("most", 7, dir.path()), Wait::No, &mut |_| {})
            .expect("seven threads");
        let mut suite = request("suite", 8, &dir.path().join("suite"));
        suite.ask.threads_min = 1;
        let near = Wait::Until(Instant::now() + Duration::from_secs(9));
        let lease = q.admit(suite, near, &mut |_| {}).expect("it starts");
        assert_eq!(lease.threads(), 1);
        drop(held);
    }

    /// Whoever keeps an answer from before the wait asks again.
    #[test]
    fn a_wait_counts_as_a_start_because_other_runs_start_meanwhile() {
        let dir = tempfile::tempdir().expect("queue");
        let q = queue(dir.path(), 0);
        let held = q
            .admit(request("all", 8, dir.path()), Wait::No, &mut |_| {})
            .expect("all threads");
        let before = fastgate_base::started::Mark::now();
        let next = request("next", 8, &dir.path().join("next"));
        let soon = Wait::Until(Instant::now() + Duration::from_millis(500));
        assert!(q.admit(next, soon, &mut |_| {}).is_err());
        assert!(!before.quiet());
        drop(held);
    }

    /// The wait for a better width starts with the first offer, not with the wait for a thread, and
    /// it ends the moment the floor is free.
    #[test]
    fn a_suite_waits_for_its_floor_from_its_first_offer_and_starts_once_it_is_free() {
        let dir = tempfile::tempdir().expect("queue");
        let q = queue(dir.path(), 0);
        let hold = |run: &str, threads| {
            let request = request(run, threads, &dir.path().join(run));
            q.admit(request, Wait::No, &mut |_| {}).expect(run)
        };
        let (most, last) = (hold("most", 7), hold("last", 1));
        let mut suite = request("suite", 8, &dir.path().join("suite"));
        suite.ask.threads_min = 1;
        let end = Instant::now() + Duration::from_secs(60);
        let waiting = super::super::WaitFor(Wait::Until(end), None);
        let mut pending = q.publish(suite, None, waiting).expect("a ticket");
        let mut look = || match q.attempt(&mut pending, waiting).expect("one look") {
            super::super::pending::Step::Granted(lease) => Ok(lease.threads()),
            super::super::pending::Step::Waits(verdict, _) => Err(verdict),
            super::super::pending::Step::Recover(_) => panic!("nothing is to be recovered"),
        };
        let mut within = || match look() {
            Err(schedule::Verdict::Waits {
                reason: schedule::Reason::Narrow { within_ms, .. },
                ..
            }) => Some(within_ms),
            Err(_) => None,
            Ok(threads) => panic!("it started on {threads}"),
        };
        assert_eq!(within(), None, "no thread is free");
        std::thread::sleep(Duration::from_millis(50));
        drop(last);
        assert_eq!(within(), Some(10_000), "the first offer starts the clock");
        std::thread::sleep(Duration::from_millis(50));
        let left = within().expect("still one thread");
        assert!((5_000..=9_950).contains(&left), "{left}");
        drop(most);
        assert_eq!(look().ok(), Some(8));
    }
}
