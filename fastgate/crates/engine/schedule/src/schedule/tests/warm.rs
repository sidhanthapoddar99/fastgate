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
            waits: true,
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
