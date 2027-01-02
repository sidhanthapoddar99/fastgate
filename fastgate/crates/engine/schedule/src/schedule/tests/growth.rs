//! Grants that follow the threads a run is granted, and never make any run wait longer.

use super::*;
use crate::model::Growth;

/// Asks for 4 GiB at least and 2 GiB for each thread.
pub(super) fn growing(run: &str, threads: (u32, u32), at: u64) -> Ticket {
    let mut ticket = ticket(run, "p", Class::Suite, threads, 4, at);
    ticket.ask.grow = Some(Growth {
        per_thread: 2 * GIB,
        most: 32 * GIB,
        ..Default::default()
    });
    ticket
}

pub(super) fn grants(plan: &Plan) -> Vec<(u32, u64)> {
    plan.entries
        .iter()
        .filter_map(|(_, verdict)| match verdict {
            Verdict::Granted {
                threads, memory, ..
            } => Some((*threads, *memory / GIB)),
            Verdict::Waits { .. } => None,
        })
        .collect()
}

/// The machine in `budget` is 24 threads and about 102 GiB, so memory follows the threads there.
#[test]
fn memory_follows_the_threads_that_were_granted() {
    for (threads, memory) in [(1, 4), (2, 4), (3, 6), (8, 16), (16, 32), (24, 32)] {
        let plan = run(&machine(), &[], vec![growing("a", (threads, threads), 0)]);
        assert_eq!(grants(&plan), [(threads, memory)]);
    }
    // Six of 24 threads are free, whatever the run could use.
    let busy = live(ticket("x", "q", Class::Suite, (18, 18), 8, 0), 18);
    let plan = run(&machine(), &[busy], vec![growing("a", (1, u32::MAX), 0)]);
    assert_eq!(grants(&plan), [(6, 12)]);
}

/// The first run has every thread and uses few of them. Its idle threads are lent, so the memory it
/// was given beyond its ask must leave room for a run that borrows them.
#[test]
fn a_run_alone_leaves_room_for_the_next_one_to_borrow_its_idle_threads() {
    let mut m = Machine::fixed(32, 64 * GIB, 59 * GIB);
    let mut budget = budget(&m);
    let mut first = growing("first", (1, u32::MAX), 0);
    first.ask.grow.as_mut().expect("grows").most = budget.memory;
    let plan_of = |m: &Machine, budget: &Budget, leases: &[Live], t: Ticket| {
        plan(budget, m, leases, &keeping(budget, vec![t]), 1_000)
    };
    let started = plan_of(&m, &budget, &[], first.clone());
    let [(24, memory)] = grants(&started)[..] else {
        panic!("it starts with every thread: {started:?}")
    };
    let mut held = live(first, 24);
    held.lease.grant.memory = memory * GIB;
    held.memory_now = Some(10 * GIB);
    held.cpu_threads = Some(2.0);
    m.memory_available -= 10 * GIB;
    m.busy_threads = 2.0;
    m.cpu_window_ms = Some(1_000);
    budget.starve_after_ms = u64::MAX;
    let next = ticket("next", "q", Class::Edit, (1, 1), 4, 1);
    let beside = plan_of(&m, &budget, &[held], next);
    assert_eq!(
        granted(&beside),
        [("next".into(), 1)],
        "{memory} {beside:?}"
    );
}

/// At the machine, the project's share, the checkout's share and a cgroup above the run, a grant
/// takes at most half of what is free there above its ask.
#[test]
fn growth_takes_at_most_half_of_what_is_free_at_every_level() {
    let whole = |edit: &dyn Fn(&mut Ticket)| {
        let mut ticket = growing("a", (24, 24), 0);
        ticket.ask.grow.as_mut().expect("grows").most = 100 * GIB;
        edit(&mut ticket);
        ticket
    };
    let floor = budget(&machine()).floor;
    let small = Machine::fixed(32, 128 * GIB, floor + 40 * GIB);
    assert_eq!(grants(&run(&small, &[], vec![whole(&|_| {})])), [(24, 24)]);
    let shares: [&dyn Fn(&mut Ticket); 2] = [
        &|t| (t.cap.threads, t.cap.memory) = (Some(24), Some(20 * GIB)),
        &|t| (t.checkout_cap.threads, t.checkout_cap.memory) = (Some(24), Some(20 * GIB)),
    ];
    for share in shares {
        let plan = run(&machine(), &[], vec![whole(share)]);
        assert_eq!(grants(&plan), [(24, 14)]);
    }
    let dir = PathBuf::from("/sys/fs/cgroup/user.slice/capped.slice");
    let mut ticket = whole(&|_| {});
    ticket.bounds = vec![dir.clone()];
    let read = Ok(CgroupMemory {
        max: 24 * GIB,
        used: 4 * GIB,
    });
    let waiter = Waiter {
        ticket,
        bounds: vec![Bound { dir, read }],
        patience: Patience::Its,
    };
    let m = machine();
    let plan = plan(&budget(&m), &m, &[], &[waiter], 1_000);
    assert_eq!(grants(&plan), [(24, 14)]);
}

/// 20 GiB stay free past the floor. The first run takes half of the threads, so it leaves half
/// of the memory, and a run beside it starts as it did before grants could grow.
#[test]
fn a_grown_grant_leaves_the_free_threads_their_part_of_the_memory() {
    let m = Machine::fixed(32, 128 * GIB, budget(&machine()).floor + 20 * GIB);
    let plan = run(
        &m,
        &[],
        vec![growing("a", (12, 12), 0), growing("b", (12, 12), 1)],
    );
    let [(_, first), (_, second)] = grants(&plan)[..] else {
        panic!("both start: {plan:?}")
    };
    assert!((9..=11).contains(&first), "{plan:?}");
    assert!((9..=11).contains(&second), "{plan:?}");
}

#[test]
fn a_run_that_fits_with_its_least_memory_never_waits_for_more() {
    let floor = budget(&machine()).floor;
    let m = Machine::fixed(32, 128 * GIB, floor + 4 * GIB);
    let plan = run(&m, &[], vec![growing("a", (24, 24), 0)]);
    assert_eq!(grants(&plan), [(24, 4)]);
}

#[test]
fn growth_stays_inside_the_project_and_checkout_shares() {
    let capped = |run, at| {
        let mut ticket = growing(run, (4, 4), at);
        ticket.cap.threads = Some(8);
        ticket.cap.memory = Some(10 * GIB);
        ticket
    };
    let plan = run(&machine(), &[], vec![capped("a", 0), capped("b", 1)]);
    assert_eq!(grants(&plan), [(4, 5), (4, 5)]);
    let mut local = growing("a", (8, 8), 0);
    local.checkout_cap.memory = Some(6 * GIB);
    let mut plan = run(&machine(), &[], vec![local.clone()]);
    // With no thread cap, the checkout's part is a third of its memory, so the ask stays.
    assert_eq!(grants(&plan), [(8, 4)]);
    local.checkout_cap.threads = Some(8);
    plan = run(&machine(), &[], vec![local]);
    assert_eq!(grants(&plan), [(8, 6)]);
}

#[test]
fn growth_stays_inside_a_cgroup_above_the_run() {
    let dir = PathBuf::from("/sys/fs/cgroup/user.slice/capped.slice");
    let under = |run, at| {
        let mut ticket = growing(run, (12, 12), at);
        ticket.bounds = vec![dir.clone()];
        let read = Ok(CgroupMemory {
            max: 24 * GIB,
            used: 4 * GIB,
        });
        let bounds = vec![Bound {
            dir: dir.clone(),
            read,
        }];
        Waiter {
            ticket,
            bounds,
            patience: Patience::Its,
        }
    };
    let m = machine();
    let waiters = [under("a", 0), under("b", 1)];
    let plan = plan(&budget(&m), &m, &[], &waiters, 1_000);
    // The second takes its ask and half of the 10 GiB the first one left.
    assert_eq!(grants(&plan), [(12, 10), (12, 9)]);
}

/// The earlier run needs more than is free now. The one that passes it may not take the memory
/// the earlier one waits for.
#[test]
fn a_run_that_passes_one_waiting_for_memory_takes_only_its_ask() {
    let m = Machine::fixed(32, 128 * GIB, 61 * GIB);
    let first = ticket("first", "q", Class::Suite, (1, 1), 60, 0);
    let plan = run(&m, &[], vec![first, growing("next", (8, 8), 1)]);
    assert!(matches!(reason(&plan, "first"), Reason::Floor { .. }));
    assert_eq!(grants(&plan), [(8, 4)]);
}

#[test]
fn a_child_keeps_the_share_it_asked_for() {
    let mut outer = ticket("outer", "p", Class::Suite, (8, 8), 32, 0);
    outer.seq = 1;
    let mut inner = growing("inner", (8, 8), 2);
    inner.parent = Some(outer.registration());
    let plan = run(&machine(), &[live(outer, 8)], vec![inner]);
    assert_eq!(grants(&plan), [(8, 4)]);
}

/// An ask for the whole budget can start at a lower grant to preserve the live floor. Only
/// a default may shrink, and it still waits when the machine can offer only half its ask.
#[test]
fn an_ask_for_the_whole_budget_starts_while_the_system_holds_a_little() {
    let with = |available| Machine::fixed(8, 32 * GIB, available);
    let most = budget(&with(32 * GIB)).memory;
    let kept = budget(&with(32 * GIB)).floor;
    let mut whole = growing("a", (1, 8), 0);
    whole.ask.memory = most;
    whole.policy.kept = budget(&with(32 * GIB)).kept();
    let start = |available, ticket: &Ticket| run(&with(available), &[], vec![ticket.clone()]);
    let plan = start(26 * GIB, &whole);
    let granted = |plan: &Plan| match plan.entries[0].1 {
        Verdict::Granted { memory, .. } => Some(memory),
        Verdict::Waits { .. } => None,
    };
    assert_eq!(granted(&plan), Some(26 * GIB - kept));
    assert_eq!(granted(&start(kept + most / 2, &whole)), None);
    // A person's own number is never lowered.
    whole.ask.grow = None;
    assert_eq!(granted(&start(26 * GIB, &whole)), None);
}

/// The same where a container's own limit, and not the machine, holds the little: 1 GiB, of which
/// other programs in it always use some.
#[test]
fn an_ask_for_a_whole_container_starts_while_others_in_it_hold_a_little() {
    const MIB: u64 = 1 << 20;
    let start = |used: u64, edit: &dyn Fn(&mut Ticket)| {
        let mut ticket = growing("a", (1, 1), 0);
        ticket.ask.memory = 896 * MIB;
        edit(&mut ticket);
        let dir = PathBuf::from("/sys/fs/cgroup");
        ticket.bounds = vec![dir.clone()];
        let read = Ok(CgroupMemory {
            max: 1024 * MIB,
            used: used * MIB,
        });
        let bounds = vec![Bound { dir, read }];
        let waiter = Waiter {
            ticket,
            bounds,
            patience: Patience::Its,
        };
        let m = machine();
        match &plan(&budget(&m), &m, &[], &[waiter], 1_000).entries[0].1 {
            Verdict::Granted { memory, .. } => Some(*memory / MIB),
            Verdict::Waits { reason, .. } => {
                assert!(matches!(reason, Reason::Cgroup { .. }), "{reason:?}");
                None
            }
        }
    };
    assert_eq!(start(100, &|_| {}), Some(896));
    assert_eq!(start(170, &|_| {}), Some(854));
    // Less than three quarters of its ask is free.
    assert_eq!(start(400, &|_| {}), None);
    // A person's own number is never lowered.
    assert_eq!(start(170, &|t| t.ask.grow = None), None);
}

#[test]
fn growth_charges_only_the_new_cpu_and_keeps_every_memory_limit() {
    let m = machine();
    let mut own = live(growing("small", (1, 32), 1), 1);
    let limit = |own: &Live, peers: &[Live]| {
        let mut leases = peers.to_vec();
        leases.push(own.clone());
        live_width(
            &m,
            &leases,
            own,
            own.lease.width_limit(own.lease.grant.memory),
        )
    };
    assert_eq!(limit(&own, &[]), 2);
    own.lease.grant.memory = 32 * GIB;
    assert_eq!(limit(&own, &[]), 24);
    // Also where one run could be given more, but not with less than that.
    if let Some(growth) = &mut own.lease.ticket.ask.grow {
        growth.most = 100 * GIB;
        growth.base = 4 * GIB;
    }
    own.lease.ticket.ask = own.lease.ticket.ask.granted(own.lease.grant.memory);
    assert_eq!(limit(&own, &[]), 24);
    own.lease.grant.memory = 30 * GIB;
    assert_eq!(limit(&own, &[]), 15);
    own.lease.grant.memory = 32 * GIB;
    let peer = live(ticket("peer", "q", Class::Suite, (20, 20), 4, 2), 20);
    assert_eq!(limit(&own, &[peer]), 4);
    own.lease.ticket.cap.threads = Some(3);
    assert_eq!(limit(&own, &[]), 3);
    own.lease.ticket.checkout_cap.threads = Some(2);
    assert_eq!(limit(&own, &[]), 2);
    own.remaining_threads = Some(1);
    assert_eq!(limit(&own, &[]), 1);
}

#[test]
fn live_growth_with_base_and_service_keeps_runner_base_plus_threads() {
    let m = Machine::fixed(16, 64 * GIB, 64 * GIB);
    let mut t = ticket("gate", "p", Class::Suite, (1, 8), 6, 1);
    let runner_base = 2 * GIB;
    let service = 2 * GIB;
    t.ask.shared_memory.insert("pg".into(), service);
    t.ask.grow = Some(Growth {
        base: runner_base + service,
        per_thread: 2 * GIB,
        most: 32 * GIB,
        ..Default::default()
    });
    t.ask = t.ask.granted(6 * GIB);
    let own = live(t, 1);
    let (width, total) = live_growth(
        &m,
        std::slice::from_ref(&own),
        (&own, 0),
        &[],
        4,
        service,
        None,
    );
    assert_eq!(width, 4);
    assert_eq!(total, runner_base + service + 4 * 2 * GIB);
    assert_eq!(
        total - service,
        runner_base + 4 * 2 * GIB,
        "runner keeps its base plus its threads' part"
    );
}

#[test]
fn growth_respects_floor_controller_base_and_external_ceiling() {
    let mut request = growing("pool", (1, 8), 0);
    request.ask.memory = 8 * GIB;
    request.ask.grow = Some(
        serde_json::from_value(serde_json::json!({
            "per_thread": 4 * GIB, "most": 36 * GIB, "base": 4 * GIB, "min_memory": 8 * GIB,
        }))
        .unwrap(),
    );
    let tight = Machine::fixed(32, 128 * GIB, budget(&machine()).floor + 6 * GIB);
    assert!(grants(&run(&tight, &[], vec![request.clone()])).is_empty());
    let large = Machine::fixed(32, 192 * GIB, 192 * GIB);
    assert_eq!(grants(&run(&large, &[], vec![request])), [(8, 36)]);
}

/// A run that started on the one free thread gets the memory for each thread it takes later, by the
/// rule its start follows: at most half of what is free above its first ask.
#[test]
fn a_live_run_gets_the_memory_for_the_threads_it_takes() {
    let mut own = live(growing("small", (1, 32), 1), 1);
    own.lease.ticket.ask = own.lease.ticket.ask.granted(4 * GIB);
    let holds = |used: u64, m: &Machine, own: &Live, peers: &[Live], bounds: &[Bound]| {
        let mut leases = peers.to_vec();
        leases.push(own.clone());
        let (threads, memory) = live_growth(m, &leases, (own, used * GIB), bounds, 32, 0, None);
        (threads, memory / GIB)
    };
    let gets =
        |m: &Machine, own: &Live, peers: &[Live], bounds: &[Bound]| holds(0, m, own, peers, bounds);
    let m = machine();
    assert_eq!(gets(&m, &own, &[], &[]), (24, 32));
    let peer = live(ticket("peer", "q", Class::Suite, (20, 20), 4, 2), 20);
    assert_eq!(gets(&m, &own, &[peer], &[]), (4, 8));
    let tight = Machine::fixed(32, 128 * GIB, budget(&m).floor + 10 * GIB);
    assert_eq!(gets(&tight, &own, &[], &[]), (4, 8));
    let under = |read| Bound {
        dir: PathBuf::from("/sys/fs/cgroup/user.slice/capped.slice"),
        read,
    };
    let of = |max, used| {
        let (max, used) = (max * GIB, used * GIB);
        under(Ok(CgroupMemory { max, used }))
    };
    assert_eq!(gets(&m, &own, &[], &[of(12, 2)]), (4, 8));
    // A limit that leaves nothing, or that nobody can read, leaves the run what it has.
    assert_eq!(gets(&m, &own, &[], &[of(4, 4)]), (2, 4));
    let unread = under(Err("permission denied".into()));
    assert_eq!(gets(&m, &own, &[], &[unread]), (2, 4));
    // The run uses 4 GiB, which come out of a cgroup only when its slice is in there.
    let mut inside = own.clone();
    assert_eq!(holds(4, &m, &inside, &[], &[of(10, 6)]), (2, 4));
    inside.slice = Some("/sys/fs/cgroup/user.slice/capped.slice/run.slice".into());
    // What it gave back while the limit was read may be free there already.
    assert_eq!(holds(4, &m, &inside, &[], &[of(10, 6)]), (2, 4));
    inside.in_limits = 4 * GIB;
    assert_eq!(holds(4, &m, &inside, &[], &[of(10, 6)]), (4, 8));
    // It started with three quarters of its ask, and is not lifted to the ask where none is free.
    let mut less = own.clone();
    less.lease.ticket.ask.memory = 8 * GIB;
    less.lease.grant.memory = 6 * GIB;
    assert_eq!(gets(&m, &less, &[], &[of(5, 5)]), (3, 6));
    // What it uses itself is no load beside it.
    let mut busy = own.clone();
    busy.cpu_threads = Some(1.0);
    let mut used = Machine::fixed(32, 128 * GIB, budget(&m).floor + 6 * GIB);
    used.busy_threads = 1.0;
    assert_eq!(holds(4, &used, &busy, &[], &[]), (4, 8));
    // A record of a program that raises no limit keeps the memory it has.
    own.lease.ticket.ask = growing("small", (1, 32), 1).ask;
    assert_eq!(gets(&m, &own, &[], &[]), (2, 4));
}

/// A run that starts with enough memory to borrow any width still gets the memory of the threads it
/// takes, or its cases wait for memory on threads it holds.
#[test]
fn a_run_that_started_with_much_memory_gets_more_with_its_threads() {
    let m = Machine::fixed(96, 384 * GIB, 384 * GIB);
    let mut own = growing("big", (1, u32::MAX), 1);
    own.ask.grow.as_mut().expect("grows").most = 300 * GIB;
    own.ask = own.ask.granted(36 * GIB);
    let mut own = live(own, 18);
    own.lease.grant.memory = 36 * GIB;
    let leases = [own.clone()];
    let (threads, memory) = live_growth(&m, &leases, (&own, 0), &[], 96, 0, None);
    assert_eq!((threads, memory / GIB), (88, 176));
}

/// A run that starts on every thread has less memory for each than its plan, because it leaves half of
/// what is free. One that started on a single thread ends up with the same threads and memory.
#[test]
fn a_run_grows_to_what_it_would_have_started_on() {
    let of = |threads, memory| {
        let m = Machine::fixed(threads, memory * GIB, memory * GIB);
        let budget = budget(&m);
        (m, budget)
    };
    for (m, budget) in [eight(0.0, 2), of(32, 128), of(96, 384)] {
        let mut ticket = growing("run", (1, u32::MAX), 1);
        ticket.policy.kept = budget.kept();
        ticket.ask.grow = Some(Growth {
            per_thread: 4 * GIB + (32 << 20),
            most: budget.memory,
            ..Default::default()
        });
        let waiters = keeping(&budget, vec![ticket.clone()]);
        let started = match &plan(&budget, &m, &[], &waiters, 0).entries[0].1 {
            Verdict::Granted {
                threads, memory, ..
            } => (*threads, *memory),
            waits => panic!("{waits:?}"),
        };
        assert_eq!(started.0, budget.threads);
        ticket.ask.grow_as_started(budget.threads);
        ticket.ask = ticket.ask.granted(4 * GIB);
        let own = live(ticket, 1);
        let grown = |peers: &[Live]| {
            let mut leases = peers.to_vec();
            leases.push(own.clone());
            live_growth(&m, &leases, (&own, 0), &[], u32::MAX, 0, None)
        };
        assert_eq!(grown(&[]), started);
        // Where another run holds memory it takes fewer threads, and none has less than at a start.
        let peer = |memory| {
            live(
                super::ticket("peer", "q", Class::Suite, (1, 1), memory, 2),
                1,
            )
        };
        if budget.threads == 6 {
            let (threads, memory) = grown(&[peer(12)]);
            assert_eq!((threads, memory / GIB), (3, 10));
            assert!(memory / 3 >= started.1 / 6);
        }
    }
}

/// A run that waits for a slot starts once the slot is free, so growth leaves it the threads and the
/// memory for that. It grows no further into the memory than half of what is then still free.
#[test]
fn a_live_run_leaves_a_waiting_run_the_room_to_start() {
    let m = Machine::fixed(32, 128 * GIB, budget(&machine()).floor + 30 * GIB);
    let mut own = growing("small", (1, 32), 1);
    own.ask = own.ask.granted(4 * GIB);
    let own = live(own, 1);
    let beside = |waiter: Option<Ticket>| {
        let mut leases = vec![own.clone()];
        leases.extend(waiter.map(|ticket| expected(&m, &leases, &ticket)));
        let (threads, memory) = live_growth(&m, &leases, (&own, 0), &[], 32, 0, None);
        (threads, memory / GIB)
    };
    let waiter = |threads, memory| ticket("next", "q", Class::Suite, threads, memory, 2);
    assert_eq!(beside(None), (9, 18));
    assert_eq!(beside(Some(waiter((1, 32), 4))), (8, 16));
    // A quarter of the 24 threads it could hold, and never less than it needs to start at all.
    assert_eq!(beside(Some(waiter((1, 32), 20))), (4, 8));
    assert_eq!(beside(Some(waiter((20, 20), 4))), (4, 8));
}

#[test]
fn service_memory_cannot_fund_runner_threads() {
    let services = 9 * GIB;
    let offer = |measured, room| {
        let mut t = growing("checks", (1, 24), 0);
        t.ask.memory += services;
        t.ask.service_bytes = services;
        let growth = t.ask.grow.as_mut().unwrap();
        growth.base = services;
        growth.most = room + services;
        growth.measured = measured;
        grants(&run(&machine(), &[], vec![t]))
    };
    let room = 44 * GIB / 10;
    assert_eq!(offer(GIB, room), [(4, 13)]);
    assert_eq!(offer(0, room), [(2, 13)]);
    assert_eq!(offer(GIB / 8, room), [(24, 13)]);
    assert_eq!(offer(GIB, 24 * GIB), [(24, 33)]);
}

#[test]
fn service_memory_cannot_pay_for_live_growth() {
    let mut t = growing("a", (1, 24), 0);
    t.ask.service_bytes = 9 * GIB;
    let g = t.ask.grow.as_mut().unwrap();
    g.measured = 3 * GIB;
    g.base = t.ask.service_bytes;
    let own = live(t, 1);
    assert_eq!(own.lease.width_limit(6 * GIB), 2);
}

#[test]
fn a_narrow_run_grows_on_the_measured_idle_part_of_a_live_peer() {
    let mut m = Machine::fixed(32, 128 * GIB, 120 * GIB);
    m.cpu_window_ms = Some(1000);
    m.busy_threads = 3.6;
    let make = |name: &str, seq, width, busy| {
        let mut t = ticket(name, name, Class::Suite, (1, 32), 4, seq);
        t.policy.kept.threads = 0;
        let mut run = live(t, width);
        run.cpu_threads = Some(busy);
        run
    };
    let own = make("small", 1, 2, 2.0);
    let mut peer = make("large", 2, 27, 1.6);
    let offer = |machine: &Machine, peer: &Live| {
        live_width(machine, &[own.clone(), peer.clone()], &own, 32)
    };
    assert_eq!(
        offer(&m, &peer),
        30,
        "only two of the peer's threads are busy"
    );
    peer.grown_ms = Some(100);
    assert_eq!(offer(&m, &peer), 5, "new work has yet to show up");
    peer.grown_ms = None;
    m.busy_threads = 29.0;
    peer.cpu_threads = Some(27.0);
    assert_eq!(offer(&m, &peer), 5, "a waking peer leaves only three free");
    m.cpu_window_ms = None;
    peer.cpu_threads = None;
    m.busy_threads = 0.0;
    assert_eq!(offer(&m, &peer), 5, "no measured interval");
}

#[test]
fn a_service_wave_keeps_its_grant_when_the_next_jobs_already_fit() {
    let m = Machine::fixed(32, 128 * GIB, 120 * GIB);
    let mut t = growing("wave", (1, 28), 1);
    t.ask.service_bytes = 3 * GIB;
    let growth = t.ask.grow.as_mut().unwrap();
    growth.base = 3 * GIB;
    growth.per_thread = 4 * GIB;
    growth.most = 100 * GIB;
    t.ask = t.ask.granted(15 * GIB);
    t.ask.allow_samples(15 * GIB);
    let mut own = live(t, 3);
    own.lease.grant.memory = 15 * GIB;
    let all = [own.clone()];
    let offered = live_growth(
        &m,
        &all,
        (&own, 3 * GIB),
        &[],
        28,
        3 * GIB,
        Some(crate::run_table::Demand::funded(8)),
    );
    assert_eq!(offered, (8, 15 * GIB));
    let need = crate::run_table::Demand {
        threads: 4,
        runner: 14 * GIB,
        active: 0,
        each: 0,
    };
    let raised = live_growth(&m, &all, (&own, 10 * GIB), &[], 28, 3 * GIB, Some(need));
    assert_eq!(
        raised,
        (4, 17 * GIB),
        "only the measured wave plus the service"
    );
}

#[test]
fn memory_can_catch_up_to_a_full_cpu_grant_paid_at_the_compiler_rate() {
    let m = Machine::fixed(32, 128 * GIB, 100 * GIB);
    let mut ticket = growing("cases", (1, 28), 1);
    ticket.ask.service_bytes = 3 * GIB;
    let growth = ticket.ask.grow.as_mut().unwrap();
    growth.base = 3 * GIB;
    growth.per_thread = 4 * GIB;
    growth.most = 100 * GIB;
    ticket.ask = ticket.ask.granted(33 * GIB);
    ticket.ask.allow_samples(33 * GIB);
    let mut own = live(ticket, 28);
    own.lease.grant.memory = 33 * GIB;
    // Twenty 1.5 GiB cases and their quarter margin, plus eight more.
    let need = crate::run_table::Demand {
        threads: 28,
        runner: 75 * GIB / 2,
        active: 20,
        each: 3 * GIB / 2,
    };
    let all = std::slice::from_ref(&own);
    let offer = live_growth(&m, all, (&own, 30 * GIB), &[], 28, 3 * GIB, Some(need));
    assert_eq!(offer, (28, 105 * GIB / 2));
}
