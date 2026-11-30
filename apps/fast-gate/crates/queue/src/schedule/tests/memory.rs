//! Memory: the cgroups above a waiter, the reserve kept free, unmeasured grants, and which waits
//! make a starved run hold others back.

use super::*;

const CG: &str = "/sys/fs/cgroup/user.slice/capped.slice";

/// A waiter under the cgroup [`CG`], which allows `max` GiB and holds `used` GiB now.
fn under(t: Ticket, max: u64, used: u64) -> Waiter {
    let mut ticket = t;
    ticket.bounds = vec![PathBuf::from(CG)];
    Waiter {
        ticket,
        held: None,
        bounds: vec![Bound {
            dir: PathBuf::from(CG),
            read: Ok(CgroupMemory {
                max: max * GIB,
                used: used * GIB,
            }),
        }],
        served_ms: 0,
    }
}

fn plan_at(leases: &[Live], waiters: &[Waiter], now: u64) -> Plan {
    let m = machine();
    plan(&budget(&m), &m, leases, waiters, now)
}

#[test]
fn two_runs_never_spend_the_same_room_in_one_cgroup() {
    let a = under(ticket("a", "p", Class::Edit, (1, 1), 6, 0), 8, 0);
    let b = under(ticket("b", "q", Class::Edit, (1, 1), 6, 1), 8, 0);
    let p = plan_at(&[], &[a, b], 1_000);
    assert_eq!(granted(&p), vec![("a".into(), 1)]);
    let room = 2 * GIB;
    assert_eq!(
        reason(&p, "b"),
        Reason::Cgroup {
            need: 6 * GIB,
            room
        }
    );
}

#[test]
fn a_running_lease_under_a_cgroup_counts_against_its_limit() {
    let mut inside = live(ticket("x", "p", Class::Edit, (1, 1), 6, 0), 1);
    inside.lease.ticket.bounds = vec![PathBuf::from(CG)];
    inside.memory_now = Some(GIB);
    inside.slice = Some(PathBuf::from(CG).join("app-fastgate_x.slice"));
    // The two measurements are independent. Keep the whole grant charged even when use is
    // visible in both readings.
    let w = || under(ticket("a", "q", Class::Edit, (1, 1), 3, 0), 8, 1);
    let p = plan_at(&[inside.clone()], &[w()], 1_000);
    assert_eq!(
        reason(&p, "a"),
        Reason::Cgroup {
            need: 3 * GIB,
            room: GIB
        }
    );
    // A lease whose slice sits outside the cgroup counts whole: the cgroup sees none of it.
    inside.slice = Some(PathBuf::from(
        "/sys/fs/cgroup/user.slice/app-fastgate_x.slice",
    ));
    let w = || under(ticket("a", "q", Class::Edit, (1, 1), 3, 0), 8, 0);
    let p = plan_at(&[inside], &[w()], 1_000);
    assert_eq!(
        reason(&p, "a"),
        Reason::Cgroup {
            need: 3 * GIB,
            room: 2 * GIB
        }
    );
}

#[test]
fn old_run_usage_cannot_credit_new_ancestor_room() {
    let mut inside = live(ticket("x", "p", Class::Edit, (1, 1), 6, 0), 1);
    inside.lease.ticket.bounds = vec![PathBuf::from(CG)];
    inside.memory_now = Some(6 * GIB);
    inside.slice = Some(PathBuf::from(CG).join("app-fastgate_x.slice"));
    // Six GiB were seen in the run, then it freed all of them before the ancestor read.
    let w = under(ticket("a", "q", Class::Edit, (1, 1), 6, 1), 8, 0);
    let p = plan_at(&[inside], &[w], 1_000);
    assert_eq!(
        reason(&p, "a"),
        Reason::Cgroup {
            need: 6 * GIB,
            room: 2 * GIB
        }
    );
}

#[test]
fn old_run_usage_cannot_credit_a_new_host_read() {
    let m = Machine::fixed(32, 128 * GIB, 42 * GIB);
    let mut live = live(suite("x", "q", 0), 4);
    live.lease.grant.memory = 16 * GIB;
    live.memory_now = Some(16 * GIB);
    let p = run(
        &m,
        &[live],
        vec![ticket("a", "p", Class::Edit, (1, 1), 16, 0)],
    );
    assert_eq!(
        reason(&p, "a"),
        Reason::Floor {
            available: 26 * GIB,
            floor: budget(&m).reserve_memory,
            need: 16 * GIB,
            machine_available: 42 * GIB,
            charged: 16 * GIB,
            reserve: budget(&m).reserve_memory,
        },
        "{p:?}"
    );
}

#[test]
fn a_cgroup_is_read_again_at_every_plan() {
    let t = ticket("a", "p", Class::Edit, (1, 1), 4, 0);
    let p = plan_at(&[], &[under(t.clone(), 8, 6)], 1_000);
    assert!(matches!(reason(&p, "a"), Reason::Cgroup { .. }));
    let p = plan_at(&[], &[under(t, 8, 1)], 1_100);
    assert_eq!(granted(&p), vec![("a".into(), 1)], "the room freed up");
}

#[test]
fn a_cgroup_that_cannot_be_read_holds_only_its_own_waiter() {
    let mut a = under(ticket("a", "p", Class::Edit, (1, 1), 1, 0), 8, 0);
    a.bounds[0].read = Err("permission denied".into());
    let b = Waiter {
        ticket: ticket("b", "q", Class::Edit, (1, 1), 1, 1),
        held: None,
        bounds: Vec::new(),
        served_ms: 0,
    };
    let p = plan_at(&[], &[a, b], 1_000);
    let why = "permission denied".to_owned();
    assert_eq!(reason(&p, "a"), Reason::Unprobed { why });
    assert_eq!(granted(&p), vec![("b".into(), 1)]);
}

#[test]
fn a_starved_run_held_back_by_its_own_limits_holds_back_no_one_else() {
    let starve = 600_001;
    let small = || Waiter {
        ticket: ticket("small", "r", Class::Suite, (2, 2), 1, 999),
        held: None,
        bounds: Vec::new(),
        served_ms: 0,
    };
    let own_cgroup = under(ticket("big", "p", Class::Suite, (2, 2), 6, 0), 8, 7);
    let p = plan_at(&[], &[own_cgroup, small()], starve);
    assert!(matches!(reason(&p, "big"), Reason::Cgroup { .. }));
    assert_eq!(granted(&p), vec![("small".into(), 2)]);
    let mut capped = ticket("big", "p", Class::Suite, (8, 8), 1, 0);
    capped.cap.threads = Some(4);
    let capped = Waiter {
        ticket: capped,
        held: None,
        bounds: Vec::new(),
        served_ms: 0,
    };
    let p = plan_at(&[], &[capped, small()], starve);
    assert!(matches!(reason(&p, "big"), Reason::ShareThreads { .. }));
    assert_eq!(granted(&p), vec![("small".into(), 2)]);
}

#[test]
fn the_memory_reserve_stays_free() {
    // 128 GiB with an explicit 20% reserve: 25.6 GiB stay free for work outside fast-gate.
    let m = Machine::fixed(32, 128 * GIB, 28 * GIB);
    let p = run(&m, &[], vec![ticket("a", "p", Class::Edit, (1, 1), 26, 0)]);
    let Reason::Floor { floor, .. } = reason(&p, "a") else {
        panic!("{p:?}")
    };
    assert_eq!(floor, budget(&m).reserve_memory);
    let p = run(&m, &[], vec![ticket("a", "p", Class::Edit, (1, 1), 2, 0)]);
    assert_eq!(granted(&p), vec![("a".into(), 1)]);
}

#[test]
fn an_unmeasured_grant_counts_against_the_floor_until_its_run_ends() {
    let m = Machine::fixed(32, 128 * GIB, 46 * GIB);
    let mut old = live(suite("x", "q", 0), 4);
    old.lease.grant.memory = 18 * GIB;
    old.memory_now = None;
    old.age_ms = 3_600_000;
    let p = run(
        &m,
        &[old],
        vec![ticket("a", "p", Class::Edit, (1, 1), 3, 0)],
    );
    assert!(matches!(reason(&p, "a"), Reason::Floor { .. }), "{p:?}");
}

fn forecast(run: &str, at: u64, hard_gib: u64) -> Ticket {
    let mut t = ticket(run, "p", Class::Suite, (1, 1), hard_gib, at);
    t.ask.memory_request = std::num::NonZeroU64::new(GIB / 2);
    t
}

#[test]
fn a_small_machine_can_pack_two_warm_jobs_and_leave_room_for_one_to_grow() {
    let m = Machine::fixed(4, 8 * GIB, 8 * GIB);
    let p = run(&m, &[], vec![forecast("a", 0, 4), forecast("b", 1, 4)]);
    assert_eq!(granted(&p), vec![("a".into(), 1), ("b".into(), 1)]);
    for (_, verdict) in p.entries {
        assert!(matches!(verdict, Verdict::Granted { memory, .. } if memory == 4 * GIB));
    }
}

#[test]
fn new_admission_charges_live_growth_and_refuses_an_unmeasured_forecast() {
    let m = Machine::fixed(4, 8 * GIB, 8 * GIB);
    let mut work = live(forecast("active", 0, 4), 1);
    let next = vec![forecast("next", 1, 4)];
    work.memory_now = Some(GIB);
    assert_eq!(work.charged(), GIB);
    let p = run(&m, &[work.clone()], next.clone());
    assert_eq!(granted(&p), vec![("next".into(), 1)]);
    for reading in [Some(3 * GIB), None] {
        work.memory_now = reading;
        let p = run(&m, &[work.clone()], next.clone());
        assert!(matches!(reason(&p, "next"), Reason::Floor { .. }));
    }
}

#[test]
fn a_tight_cgroup_cannot_spend_the_largest_growth_reserve() {
    let mut active = live(forecast("active", 0, 4), 1);
    active.lease.ticket.bounds = vec![PathBuf::from(CG)];
    active.memory_now = Some(GIB);
    let next = forecast("next", 1, 2);
    let p = plan_at(&[active.clone()], &[under(next.clone(), 5, 0)], 1_000);
    assert_eq!(granted(&p), vec![("next".into(), 1)]);
    let p = plan_at(&[active], &[under(next, 4, 0)], 1_000);
    assert_eq!(
        reason(&p, "next"),
        Reason::Cgroup {
            need: 3 * GIB + GIB / 2,
            room: 3 * GIB,
        }
    );
}

#[test]
fn the_project_share_reserves_growth_and_a_legacy_ask_charges_its_full_cap() {
    let m = Machine::fixed(4, 8 * GIB, 8 * GIB);
    let mut first = forecast("a", 0, 4);
    first.cap.memory = Some(4 * GIB);
    let mut next = forecast("b", 1, 4);
    let p = run(&m, &[], vec![first.clone(), next.clone()]);
    assert!(matches!(reason(&p, "b"), Reason::ShareMemory { .. }));
    first.cap = Cap::default();
    next.ask.memory_request = None;
    let p = run(&m, &[], vec![first, next]);
    assert!(granted(&p).len() == 1, "{p:?}");
}
