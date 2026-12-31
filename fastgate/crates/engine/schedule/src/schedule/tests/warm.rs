//! A grant includes one full allowance for each shared external service.
//! The corresponding server is charged once across compatible runners.
use super::*;

fn client(id: &str, service: &str) -> Ticket {
    let mut t = ticket(id, "p", Class::Edit, (1, 1), 40, 0);
    t.ask.shared_memory.insert(service.into(), 20 * GIB);
    t
}

#[test]
fn warm_memory_is_paid_once_for_both_projected_and_live_borrowers() {
    let m = machine();
    let requests = || {
        vec![
            client("a", "x"),
            client("b", "x"),
            client("c", "x"),
            client("d", "y"),
        ]
    };
    // 3 runners at 20 GiB plus the 20 GiB server fit. A second server with
    // another runner would cost 120 GiB, above the 80% machine budget.
    let expected = vec![
        ("a".to_owned(), 1),
        ("b".to_owned(), 1),
        ("c".to_owned(), 1),
    ];
    assert_eq!(granted(&run(&m, &[], requests())), expected);
    for held in 1..=3 {
        let mut jobs = requests();
        let owners = jobs
            .drain(..held)
            .map(|t| {
                let mut l = live(t, 1);
                l.memory_now = Some(20 * GIB);
                l
            })
            .collect::<Vec<_>>();
        assert_eq!(granted(&run(&m, &owners, jobs)), expected[held..]);
    }
}

#[test]
fn warm_memory_obeys_the_project_and_checkout_cap_without_double_charging() {
    for local in [true, false] {
        let mut pending = vec![client("a", "x"), client("b", "x"), client("c", "x")];
        for t in &mut pending {
            let cap = if local {
                &mut t.checkout_cap
            } else {
                &mut t.cap
            };
            cap.memory = Some(60 * GIB);
        }
        assert_eq!(
            granted(&run(&machine(), &[], pending)),
            [("a".into(), 1), ("b".into(), 1)]
        );
    }
}

#[test]
fn warm_memory_keeps_each_runner_charge_and_its_full_hard_grant() {
    let m = machine();
    let mut live = live(client("a", "x"), 1);
    live.memory_now = Some(20 * GIB);
    let plan = run(&m, &[live], vec![client("b", "x"), client("c", "y")]);
    assert_eq!(granted(&plan), [("b".into(), 1), ("c".into(), 1)]);
    for (_, result) in plan.entries {
        let Verdict::Granted { memory, .. } = result else {
            panic!("expected a grant")
        };
        assert_eq!(memory, 40 * GIB);
    }
}

#[test]
fn warm_memory_in_an_ancestor_needs_the_same_project_and_allowance() {
    let m = machine();
    let dir = std::path::PathBuf::from("/group");
    let mut held = live(client("owner", "x"), 1);
    held.lease.ticket.bounds.push(dir.clone());
    held.memory_now = None;
    for variant in ["same", "other", "larger", "other-project"] {
        let mut next = client("peer", "x");
        match variant {
            "other" => next = client("peer", "y"),
            "larger" => {
                next.ask.shared_memory.insert("x".into(), 21 * GIB);
            }
            "other-project" => next.who.project = "q".into(),
            _ => {}
        }
        let waiter = Waiter {
            ticket: next,
            bounds: vec![Bound {
                dir: dir.clone(),
                read: Ok(CgroupMemory {
                    max: 60 * GIB,
                    used: 0,
                }),
            }],
            patience: Patience::Its,
        };
        let plan = plan(
            &budget(&m),
            &m,
            std::slice::from_ref(&held),
            &[waiter],
            1000,
        );
        assert_eq!(
            !granted(&plan).is_empty(),
            variant == "same",
            "{variant} {plan:?}"
        );
    }
}

#[test]
fn warm_allowances_with_distinct_sizes_are_independent_of_scan_order() {
    let mut a = client("a", "x");
    a.ask.shared_memory.insert("x".into(), 21 * GIB);
    let b = client("b", "x");
    let mut c = client("c", "x");
    c.ask.shared_memory.insert("x".into(), 21 * GIB);
    for mut jobs in [vec![a.clone(), b.clone()], vec![b, a]] {
        jobs.push(c.clone());
        for (i, job) in jobs.iter_mut().enumerate() {
            job.seq = i as u64 + 1;
        }
        let m = machine();
        assert_eq!(granted(&run(&m, &[], jobs.clone())).len(), 3);
        let owners = jobs
            .drain(..2)
            .map(|t| {
                let mut l = live(t, 1);
                l.memory_now = None;
                l
            })
            .collect::<Vec<_>>();
        assert_eq!(granted(&run(&m, &owners, jobs)), [("c".into(), 1)]);
    }
}

#[test]
fn a_pool_may_settle_padding_beside_a_fully_funded_catalog() {
    use crate::model::{Growth, Limits};
    use fastgate_base::amount::Amount;
    let catalog = 13 * GIB / 4;
    let mut limits = Limits::test_defaults();
    limits.reserve_memory = Some(Amount::Count(2 * GIB));
    limits.memory_floor = Amount::Count(2 * GIB);
    let machine = Machine::fixed(8, 16 * GIB, 63 * GIB / 4);
    let budget = limits.budget(&machine).unwrap();
    let mut owner = Ticket::fixture("catalog", 0, catalog);
    owner.ask.shared_memory.insert("catalog".into(), catalog);
    let mut held = live(owner, 0);
    // A kept service has no separate process in a runner slice.
    held.memory_now = None;
    for active in [&[][..], std::slice::from_ref(&held)] {
        let request = |minimum| {
            let mut t = Ticket::fixture("pool", 1, 14 * GIB);
            t.ask.shared_memory.insert("catalog".into(), catalog);
            t.ask.grow = Some(Growth {
                min_memory: minimum,
                most: 14 * GIB,
                per_thread: 4 * GIB,
                ..Default::default()
            });
            plan(&budget, &machine, active, &keeping(&budget, vec![t]), 1000)
        };
        // An ordinary shared ticket has no proof that the runner fits with less.
        assert!(granted(&request(0)).is_empty());
        assert!(granted(&request(catalog)).is_empty());
        let result = request(3 * catalog + 7 * GIB / 2);
        let Verdict::Granted { memory, .. } = result.entries[0].1 else {
            panic!("{result:?}")
        };
        assert_eq!(memory, 55 * GIB / 4);
    }
}

/// A server is not measured, so the 4 GiB of the one that runs share may all come back when they
/// end. They come back once, however many runs pay for it.
#[test]
fn a_starved_run_waits_for_the_memory_of_a_server_once() {
    let m = Machine::fixed(32, 18 * GIB, 9 * GIB);
    let now = budget(&m).starve_after_ms;
    let on = |run: &str, gib| {
        let mut t = ticket(run, "p", Class::Suite, (1, 1), gib, 0);
        t.ask.shared_memory.insert("x".into(), 4 * GIB);
        t
    };
    for measured in [true, false] {
        let busy = ["a", "b"].map(|run| {
            let mut l = live(on(run, 5), 1);
            (l.memory_now, l.held) = if measured {
                (Some(GIB), GIB)
            } else {
                (None, 0)
            };
            l
        });
        // 9 GiB are free, and 6 come back: one from each run, and the server's 4. The floor is 1.5.
        for (gib, waits) in [(13, true), (14, false)] {
            let old = ticket("old", "q", Class::Suite, (1, 1), gib, 0);
            let small = ticket("small", "r", Class::Suite, (1, 1), 1, now);
            let asks = keeping(&budget(&m), vec![old, small]);
            let p = plan(&budget(&m), &m, &busy, &asks, now);
            assert_eq!(
                granted(&p).is_empty(),
                waits,
                "{gib} GiB, {measured}: {p:?}"
            );
        }
    }
}

#[test]
fn a_growing_service_counts_once_at_the_larger_size_in_either_order() {
    use crate::model::Service;
    let one = |id: &str, size: u64| {
        let mut t = client(id, "x");
        t.ask.services.insert(
            "x".into(),
            Service {
                fixed: false,
                name: "db".into(),
                limit: 30 * GIB,
                reservation: None,
            },
        );
        t.ask.shared_memory.insert("x".into(), size * GIB);
        t.ask.memory = (20 + size) * GIB;
        t
    };
    for (a, b) in [(10, 25), (25, 10)] {
        let mut held = [live(one("a", a), 1), live(one("b", b), 1)];
        for l in &mut held {
            l.memory_now = None;
        }
        let next = |n| ticket("c", "p", Class::Edit, (1, 1), n, 0);
        assert!(granted(&run(&machine(), &held, vec![next(38)])).is_empty());
        assert_eq!(
            granted(&run(&machine(), &held, vec![next(37)])),
            [("c".into(), 1)]
        );
    }
}
