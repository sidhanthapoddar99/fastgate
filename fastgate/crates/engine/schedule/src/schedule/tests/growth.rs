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
            waits: true,
        }
    };
    let m = machine();
    let waiters = [under("a", 0), under("b", 1)];
    let plan = plan(&budget(&m), &m, &[], &waiters, 1_000);
    assert_eq!(grants(&plan), [(12, 10), (12, 10)]);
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

/// On a large machine the threads bring their memory past the usual most, and half of what is free
/// stays for the runs that start beside it. A machine whose half is less changes nothing.
#[test]
fn many_threads_pass_the_most_with_at_most_half_of_what_is_free() {
    let wide = |run, at, most_wide| {
        let mut ticket = growing(run, (1, u32::MAX), at);
        ticket.ask.grow.as_mut().expect("grows").wide = most_wide;
        ticket
    };
    let large = Machine::fixed(96, 370 * GIB, 363 * GIB);
    let b = growing("a", (1, 1), 0).policy.budget(&large);
    let grant = |m: &Machine, ticket| grants(&run(m, &[], vec![ticket]))[0];
    let (threads, before) = grant(&large, wide("a", 0, 0));
    assert_eq!(before, 32);
    let (same, memory) = grant(&large, wide("a", 0, b.memory));
    let half = b.memory.min(363 * GIB - b.floor) / 2 / GIB;
    assert_eq!((same, memory), (threads, half.min(2 * u64::from(threads))));
    assert!(memory > 100, "{memory}");
    // Half of the machine is less than the usual most, so that holds.
    let small = Machine::fixed(48, 64 * GIB, 64 * GIB);
    let whole = growing("a", (1, 1), 0).policy.budget(&small).memory;
    assert_eq!(
        grant(&small, wide("a", 0, whole)),
        grant(&small, wide("a", 0, 0))
    );
}

/// The half is taken at each level, so a second checkout of a project with a memory share still
/// starts, and a run under a tight cgroup leaves half of that.
#[test]
fn past_the_most_half_of_a_share_stays_free() {
    let large = Machine::fixed(96, 370 * GIB, 363 * GIB);
    let mut ticket = growing("a", (48, 48), 0);
    ticket.ask.grow.as_mut().expect("grows").wide = 100 * GIB;
    ticket.cap.memory = Some(100 * GIB);
    ticket.cap.threads = Some(48);
    assert_eq!(grants(&run(&large, &[], vec![ticket.clone()])), [(48, 50)]);
    ticket.cap = Default::default();
    let dir = PathBuf::from("/sys/fs/cgroup/user.slice/capped.slice");
    ticket.bounds = vec![dir.clone()];
    let read = Ok(CgroupMemory {
        max: 90 * GIB,
        used: 10 * GIB,
    });
    let waiter = Waiter {
        ticket,
        bounds: vec![Bound { dir, read }],
        waits: true,
    };
    let plan = plan(&budget(&large), &large, &[], &[waiter], 1_000);
    let [(48, memory)] = grants(&plan)[..] else {
        panic!("{plan:?}")
    };
    assert!((36..=40).contains(&memory), "{memory}");
}
