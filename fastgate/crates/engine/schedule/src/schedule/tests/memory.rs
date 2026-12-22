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
        bounds: vec![Bound {
            dir: PathBuf::from(CG),
            read: Ok(CgroupMemory {
                max: max * GIB,
                used: used * GIB,
            }),
        }],
        patience: Patience::Its,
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
            dir: PathBuf::from(CG),
            need: 6 * GIB,
            room,
        }
    );
}

#[test]
fn running_leases_commit_their_full_grant_under_an_ancestor() {
    let mut running = live(ticket("x", "p", Class::Edit, (1, 1), 6, 0), 1);
    running.lease.ticket.bounds = vec![PathBuf::from(CG)];
    let inside = PathBuf::from(CG).join("app-fastgate_x.slice");
    let outside = PathBuf::from("/sys/fs/cgroup/user.slice/app-fastgate_x.slice");
    // (Case, slice, live GiB, ancestor GiB, requested GiB, arrival, expected room GiB).
    for (case, slice, live_use, ancestor_use, ask, arrival, room) in [
        ("both reads see the same use", &inside, 1, 1, 3, 0, 1),
        (
            "the ancestor cannot see the outside slice",
            &outside,
            1,
            0,
            3,
            0,
            2,
        ),
        ("the live reading predates reclaim", &inside, 6, 0, 6, 1, 2),
    ] {
        running.memory_now = Some(live_use * GIB);
        running.slice = Some(slice.to_path_buf());
        let waiter = under(
            ticket("a", "q", Class::Edit, (1, 1), ask, arrival),
            8,
            ancestor_use,
        );
        let plan = plan_at(std::slice::from_ref(&running), &[waiter], 1_000);
        assert_eq!(
            reason(&plan, "a"),
            Reason::Cgroup {
                dir: PathBuf::from(CG),
                need: ask * GIB,
                room: room * GIB,
            },
            "{case}"
        );
    }
}

#[test]
fn a_lease_using_more_than_its_grant_leaves_that_much_less_room() {
    let mut lease = live(ticket("a", "p", Class::Edit, (1, 1), 2, 0), 1);
    lease.lease.ticket.bounds.push(PathBuf::from(CG));
    let waiter = under(ticket("b", "q", Class::Edit, (1, 1), 6, 1), 8, 1);
    // 8 GiB, less 1 GiB in use outside the lease.
    for (used, left) in [(1, 5), (2, 5), (3, 4)] {
        lease.memory_now = Some(used * GIB);
        let plan = plan_at(
            std::slice::from_ref(&lease),
            std::slice::from_ref(&waiter),
            1_000,
        );
        assert!(matches!(
            reason(&plan, "b"),
            Reason::Cgroup { room, .. } if room == left * GIB
        ));
    }
}

#[test]
fn old_run_usage_cannot_credit_a_new_host_read() {
    let m = Machine::fixed(32, 128 * GIB, 18 * GIB);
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
            available: 2 * GIB,
            floor: budget(&m).floor,
            need: 16 * GIB,
            machine_available: 18 * GIB,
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
        bounds: Vec::new(),
        patience: Patience::Its,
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
        bounds: Vec::new(),
        patience: Patience::Its,
    };
    let own_cgroup = under(ticket("big", "p", Class::Suite, (2, 2), 6, 0), 8, 7);
    let p = plan_at(&[], &[own_cgroup, small()], starve);
    assert!(matches!(reason(&p, "big"), Reason::Cgroup { .. }));
    assert_eq!(granted(&p), vec![("small".into(), 2)]);
    let mut capped = ticket("big", "p", Class::Suite, (8, 8), 1, 0);
    capped.cap.threads = Some(4);
    let capped = Waiter {
        ticket: capped,
        bounds: Vec::new(),
        patience: Patience::Its,
    };
    let p = plan_at(&[], &[capped, small()], starve);
    assert!(matches!(reason(&p, "big"), Reason::ShareThreads { .. }));
    assert_eq!(granted(&p), vec![("small".into(), 2)]);
}

#[test]
fn the_live_memory_floor_stays_free_after_outside_work_uses_the_reserve() {
    let m = Machine::fixed(32, 128 * GIB, 27 * GIB);
    let p = run(&m, &[], vec![ticket("a", "p", Class::Edit, (1, 1), 26, 0)]);
    let Reason::Floor { floor, .. } = reason(&p, "a") else {
        panic!("{p:?}")
    };
    assert_eq!(floor, budget(&m).floor);
    let p = run(&m, &[], vec![ticket("a", "p", Class::Edit, (1, 1), 25, 0)]);
    assert_eq!(granted(&p), vec![("a".into(), 1)]);
}

#[test]
fn an_unmeasured_grant_counts_against_the_floor_until_its_run_ends() {
    let m = Machine::fixed(32, 128 * GIB, 22 * GIB);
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

#[test]
fn two_warm_peers_cannot_spend_the_room_a_cold_job_needs() {
    let peer = |name| {
        let mut t = ticket(name, "p", Class::Edit, (1, 1), 2, 0);
        t.bounds = vec![PathBuf::from(CG)];
        // Older tickets can carry a 256 MiB forecast alongside the 2 GiB cap.
        let mut wire = serde_json::to_value(t).expect("ticket");
        wire["ask"]["memory_request"] = (GIB / 4).into();
        let ticket = serde_json::from_value(wire).expect("read older ticket");
        live(ticket, 1)
    };
    let mut peers = [peer("warm-a"), peer("warm-b")];
    let mut cold = under(ticket("cold", "q", Class::Edit, (1, 1), 4, 1), 7, 0);
    cold.bounds[0].read.as_mut().expect("bound").used = GIB / 4;
    for usage in [GIB / 8, 7 * GIB / 4] {
        for peer in &mut peers {
            peer.memory_now = Some(usage);
        }
        let p = plan_at(&peers, std::slice::from_ref(&cold), 1_000);
        assert!(matches!(reason(&p, "cold"), Reason::Cgroup { need, .. } if need == 4 * GIB));
    }
    let p = plan_at(&peers[..1], &[cold], 1_000);
    assert_eq!(granted(&p), vec![("cold".into(), 1)]);
}

#[test]
fn an_admission_forecast_cannot_change_the_granted_memory_limit() {
    let m = Machine::fixed(32, 128 * GIB, 5 * GIB);
    let mut ticket = super::ticket("run", "p", Class::Suite, (1, 1), 8, 0);
    let cold = run(&m, &[], vec![ticket.clone()]);
    assert!(matches!(reason(&cold, "run"), Reason::Floor { .. }));
    ticket.memory_estimate = Some(GIB);
    let warm = run(&m, &[], vec![ticket.clone()]);
    assert!(matches!(
        reason(&warm, "run"),
        Reason::Floor { need, .. } if need == 8 * GIB
    ));

    let m = Machine::fixed(32, 128 * GIB, budget(&m).floor + 8 * GIB);
    let p = run(&m, &[], vec![ticket.clone()]);
    assert_eq!(
        p.verdict(&ticket.run),
        Some(&Verdict::Granted {
            reserve: ticket.policy.budget(&m).kept(),
            threads: 1,
            memory: 8 * GIB
        })
    );
    ticket.cap.memory = Some(4 * GIB);
    assert!(never_fits(&budget(&m), &m, &ticket).is_some());
}
