//! Memory: the cgroups above a waiter, the reserve kept free, unmeasured grants, and which waits
//! make a starved run hold others back.

use super::*;

const CG: &str = "/sys/fs/cgroup/user.slice/capped.slice";

#[test]
fn a_memory_wait_names_the_shortfall_when_both_sizes_round_alike() {
    let need = 12 * GIB;
    let free = need - (7 << 20);
    let floor = 3 * GIB / 2;
    let charged = GIB;
    let reasons = [
        Reason::Floor {
            available: free - charged,
            machine_available: free,
            reserve: 3 * GIB,
            floor,
            charged,
            need: need - floor - charged,
        },
        Reason::Memory { need, free },
        Reason::ShareMemory {
            need,
            free,
            checkout: true,
        },
        Reason::Cgroup {
            dir: CG.into(),
            need,
            room: free,
        },
    ];
    for reason in reasons {
        let why = crate::reason::waiting_text(&reason, 3 * GIB);
        assert!(why.contains("7.0 MiB short"), "{why}");
        assert!(why.contains("12.0 GiB"), "{why}");
    }
    let tiny = Reason::Memory {
        need,
        free: need - 1,
    };
    assert!(crate::reason::reason_text(&tiny).contains("1 B short"));
}

/// A waiter under the cgroup [`CG`], which allows `max` GiB and holds `used` GiB now.
pub(super) fn under(t: Ticket, max: u64, used: u64) -> Waiter {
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

/// It starts only once both leave enough, so it waits for the one that leaves less.
#[test]
fn a_run_that_two_limits_hold_back_names_the_one_that_leaves_less() {
    let mut other = live(ticket("x", "p", Class::Suite, (1, 1), 1, 0), 1);
    other.lease.grant.memory = budget(&machine()).memory - 3 * GIB;
    let need = 7 * GIB;
    let waits = |room| {
        let ask = under(ticket("a", "q", Class::Edit, (1, 1), 7, 1), room, 0);
        reason(&plan_at(std::slice::from_ref(&other), &[ask], 1_000), "a")
    };
    let free = 3 * GIB;
    assert_eq!(waits(6), Reason::Memory { need, free });
    let (dir, room) = (PathBuf::from(CG), 2 * GIB);
    assert_eq!(waits(2), Reason::Cgroup { dir, need, room });
}

/// A run of 7 GiB below [`CG`], whose slice held `gib` GiB all the while the limit was read.
fn holding(run: &str, at: u64, gib: u64) -> Live {
    let mut running = live(ticket(run, "p", Class::Suite, (1, 1), 7, at), 1);
    running.in_limits = gib * GIB;
    running.slice = Some(PathBuf::from(CG).join(format!("app-fastgate_{run}.slice")));
    running
}

/// The GiB that a limit of 16 leaves beside `leases`, as a run is told that asks for all of them.
fn left(leases: &[Live], used: u64) -> u64 {
    let ask = under(ticket("a", "q", Class::Edit, (1, 1), 16, 9), 16, used);
    match reason(&plan_at(leases, &[ask], 1_000), "a") {
        Reason::Cgroup { room, .. } => room / GIB,
        other => panic!("{other:?}"),
    }
}

/// The use of a cgroup has in it what the runs inside hold, so only the rest of their 7 GiB counts
/// beside it.
#[test]
fn what_a_run_holds_counts_against_a_limit_above_it_once() {
    // (GiB held, GiB used in the cgroup, GiB left).
    for (held, used, room) in [
        (7, 7, 9),
        (3, 3, 9),
        (0, 0, 9),
        (7, 10, 6),
        // What it gave back meanwhile was not seen, and what it took above its grant is used.
        (0, 7, 2),
        (9, 9, 7),
        (7, 16, 0),
    ] {
        let said = left(&[holding("x", 0, held)], used);
        assert_eq!(said, room, "{held} GiB held, {used} GiB used");
    }
    assert_eq!(left(&[holding("x", 0, 7), holding("y", 1, 4)], 11), 2);
    // What one takes above its grant is no credit for another.
    assert_eq!(left(&[holding("x", 0, 9), holding("y", 1, 0)], 9), 0);
    let next = |gib| under(ticket("a", "q", Class::Edit, (1, 1), gib, 9), 16, 7);
    let starts = |gib| !granted(&plan_at(&[holding("x", 0, 7)], &[next(gib)], 1_000)).is_empty();
    assert!(starts(9) && !starts(10));
}

/// A run can be counted against a limit that its slice lies outside of, because its caller is below
/// it. That limit has nothing of the run in its use.
#[test]
fn what_a_run_holds_outside_a_limit_is_no_part_of_its_use() {
    let mut outside = holding("x", 0, 7);
    outside.lease.ticket.bounds = vec![PathBuf::from(CG)];
    assert_eq!(left(std::slice::from_ref(&outside), 7), 9);
    outside.slice = Some("/sys/fs/cgroup/user.slice/app-fastgate_x.slice".into());
    assert_eq!(left(&[outside], 7), 2);
}

#[test]
fn what_a_nested_run_holds_in_a_cgroup_is_part_of_what_its_parent_holds() {
    let outer = holding("x", 0, 4);
    let mut inner = holding("y", 1, 4);
    inner.lease.ticket.parent = Some(outer.lease.ticket.registration());
    assert_eq!(left(&[outer, inner], 4), 9);
}

/// 3 of the 7 GiB of each run are for the server they share, which no slice holds.
#[test]
fn the_memory_of_a_shared_server_stays_reserved_beside_a_full_run() {
    let on = |run, at| {
        let mut running = holding(run, at, 4);
        running.memory_now = Some(4 * GIB);
        let server = ("store".to_owned(), 3 * GIB);
        running.lease.ticket.ask.shared_memory.extend([server]);
        running
    };
    // Both slices are full, so of the 16 GiB only the server's 3 are still to come.
    assert_eq!(left(&[on("x", 0), on("y", 1)], 8), 5);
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

/// A run of 16 GiB used all of it when it was looked at. It gave that back before the machine was
/// read, so the 18 GiB that are free are all the machine has beside what the run may take again.
#[test]
fn old_run_usage_cannot_credit_a_new_host_read() {
    let m = Machine::fixed(32, 128 * GIB, 18 * GIB);
    let mut live = live(suite("x", "q", 0), 4);
    live.lease.grant.memory = 16 * GIB;
    live.memory_now = Some(16 * GIB);
    live.held = 0;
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

/// 18 GiB are free beside a run of 16 GiB, and the next one asks for 12. The free memory leaves out
/// what the run holds, so only the rest of its 16 GiB counts against it.
#[test]
fn memory_that_a_run_holds_counts_against_the_free_memory_once() {
    let m = Machine::fixed(32, 128 * GIB, 18 * GIB);
    let floor = budget(&m).floor;
    // (GiB held, GiB of the grant that are still to come).
    for (held, to_come) in [(0, 16), (6, 10), (15, 1), (16, 0), (20, 0)] {
        let mut live = live(suite("x", "q", 0), 4);
        live.lease.grant.memory = 16 * GIB;
        live.memory_now = Some(held * GIB);
        live.held = held * GIB;
        let p = run(
            &m,
            &[live],
            vec![ticket("a", "p", Class::Edit, (1, 1), 12, 0)],
        );
        if (18 - to_come) * GIB >= 12 * GIB + floor {
            assert_eq!(granted(&p), [("a".to_owned(), 1)], "{held} GiB held: {p:?}");
            continue;
        }
        let Reason::Floor {
            available, charged, ..
        } = reason(&p, "a")
        else {
            panic!("{held} GiB held: {p:?}")
        };
        assert_eq!((available, charged), ((18 - to_come) * GIB, to_come * GIB));
    }
}

/// The sum of the grants still has to fit in what fastgate may give out, however little the runs
/// use of it.
#[test]
fn held_memory_adds_nothing_to_what_fastgate_may_give_out() {
    let m = machine();
    let mut live = live(suite("x", "q", 0), 4);
    live.lease.grant.memory = budget(&m).memory;
    (live.memory_now, live.held) = (Some(10 * GIB), 10 * GIB);
    let p = run(
        &m,
        &[live],
        vec![ticket("a", "p", Class::Edit, (1, 1), 2, 0)],
    );
    let Reason::Memory { free, .. } = reason(&p, "a") else {
        panic!("{p:?}")
    };
    assert_eq!(free, 0);
}

/// A command inside another run's grant holds memory of that grant, which counts for it once.
#[test]
fn what_a_nested_run_holds_is_part_of_what_its_parent_holds() {
    let m = Machine::fixed(32, 128 * GIB, 18 * GIB);
    let mut outer = live(suite("x", "q", 0), 4);
    outer.lease.grant.memory = 16 * GIB;
    outer.held = 6 * GIB;
    let mut inner = live(edit("y", "q", 1), 1);
    inner.lease.ticket.parent = Some(outer.lease.ticket.registration());
    inner.held = 6 * GIB;
    let next = ticket("a", "p", Class::Edit, (1, 1), 12, 2);
    let p = run(&m, &[outer, inner], vec![next]);
    let Reason::Floor { available, .. } = reason(&p, "a") else {
        panic!("{p:?}")
    };
    assert_eq!(available, 8 * GIB);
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

/// What the runs below a limit give back is room for the one that waited too long below it. What
/// other programs hold there never comes back.
#[test]
fn a_starved_run_below_a_limit_holds_back_only_the_runs_below_it() {
    let starve = 600_001;
    let plan = |used: u64, own: u64| {
        let mut busy = live(ticket("x", "q", Class::Suite, (1, 1), 7, 0), 1);
        busy.lease.ticket.bounds = vec![CG.into()];
        busy.slice = Some(PathBuf::from(CG).join("app-x.slice"));
        busy.in_limits = own * GIB;
        let young = |run: &str| ticket(run, "r", Class::Suite, (1, 1), 2, starve - 1);
        let beside = Waiter {
            ticket: young("beside"),
            bounds: Vec::new(),
            patience: Patience::Its,
        };
        let old = ticket("old", "p", Class::Suite, (1, 1), 10, 0);
        let below = [old, young("small")].map(|ticket| under(ticket, 16, used));
        plan_at(&[busy], &[&below[..], &[beside]].concat(), starve)
    };
    let p = plan(7, 7);
    assert!(matches!(reason(&p, "old"), Reason::Cgroup { .. }), "{p:?}");
    let held =
        matches!(reason(&p, "small"), Reason::BehindStarved { run } if run.as_str() == "old");
    assert!(held, "{p:?}");
    assert_eq!(granted(&p), vec![("beside".into(), 1)]);
    let p = plan(10, 3);
    let both = vec![("beside".into(), 1), ("small".into(), 1)];
    assert_eq!(granted(&p), both, "9 of 16 GiB can come free: {p:?}");
}

/// A gate with `--max-memory` that waited too long keeps the room below that limit. It counts for
/// every run of its checkout, so only those wait. An entry of an older fastgate can name one for its
/// whole project.
#[test]
fn a_starved_run_below_the_limit_of_its_gate_is_passed_by_no_run_that_counts_there_too() {
    let starve = 600_001;
    let plan = |limit: fn(&mut Ticket) -> &mut Cap, waited: u64| {
        let of = |run: &str, checkout: &str, gib: u64, at: u64| {
            let mut t = ticket(run, "p", Class::Suite, (1, 1), gib, at);
            t.who.worktree = checkout.into();
            t
        };
        let mut old = of("old", "/a", 6, starve - waited);
        limit(&mut old).memory = Some(10 * GIB);
        let young = [("same", "/a"), ("other", "/b")];
        let young = young.map(|(run, checkout)| of(run, checkout, 2, starve));
        let busy = [live(of("x", "/a", 7, 0), 1)];
        plan_at(&busy, &waiting([vec![old], young.into()].concat()), starve)
    };
    let started = |p: &Plan| {
        granted(p)
            .into_iter()
            .map(|(run, _)| run)
            .collect::<Vec<_>>()
    };
    let gate: fn(&mut Ticket) -> &mut Cap = |t| &mut t.checkout_cap;
    let project: fn(&mut Ticket) -> &mut Cap = |t| &mut t.cap;
    assert_eq!(started(&plan(gate, starve)), ["other"]);
    assert_eq!(started(&plan(project, starve)), [""; 0]);
    // One that has not waited too long keeps nobody back.
    assert_eq!(started(&plan(gate, 1)), ["other", "same"]);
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
