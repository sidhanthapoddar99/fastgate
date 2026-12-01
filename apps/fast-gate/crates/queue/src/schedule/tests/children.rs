use super::*;

fn parent() -> Ticket {
    let mut outer = ticket("outer", "outer-project", Class::Suite, (4, 4), 8, 0);
    outer.seq = 1;
    outer.ledger_root = Some("test-ledger".into());
    outer
}

fn child(outer: &Ticket, id: &str, seq: u64, threads: u32, memory: u64) -> Ticket {
    let mut ticket = ticket(
        id,
        "inner-project",
        Class::Suite,
        (threads, threads),
        memory,
        0,
    );
    ticket.seq = seq;
    ticket.ledger_root = outer.ledger_root.clone();
    ticket.parent = Some(outer.registration());
    ticket
}

#[test]
fn children_only_debit_the_parent_and_concurrent_offers_cannot_spend_the_same_room() {
    let outer = parent();
    let a = child(&outer, "a", 2, 2, 4);
    let b = child(&outer, "b", 3, 2, 4);
    let c = child(&outer, "c", 4, 1, 1);
    let other = ticket("elsewhere", "elsewhere", Class::Suite, (16, 16), 8, 0);
    let plan = run(
        &machine(),
        &[live(outer.clone(), 4)],
        vec![a.clone(), b.clone(), c.clone(), other.clone()],
    );
    assert_eq!(
        granted(&plan),
        vec![("a".into(), 2), ("b".into(), 2), ("elsewhere".into(), 16)]
    );
    assert_eq!(reason(&plan, "c"), Reason::Threads { need: 1, free: 0 });

    let plan = run(
        &machine(),
        &[live(outer, 4), live(a, 2), live(b, 2)],
        vec![c, other],
    );
    assert_eq!(granted(&plan), vec![("elsewhere".into(), 16)]);
    assert_eq!(reason(&plan, "c"), Reason::Threads { need: 1, free: 0 });
}

#[test]
fn a_child_keeps_its_checkout_cap_and_cannot_borrow_a_different_registration() {
    let outer = parent();
    let mut cap = child(&outer, "capped", 2, 2, 4);
    cap.checkout_cap.threads = Some(1);
    let mut stale = child(&outer, "stale", 3, 1, 1);
    stale.parent.as_mut().expect("parent").ledger_root = Some("different-ledger".into());
    let plan = run(&machine(), &[live(outer, 4)], vec![cap, stale]);
    assert_eq!(
        reason(&plan, "capped"),
        Reason::ShareThreads { need: 2, free: 1 }
    );
    assert_eq!(
        reason(&plan, "stale"),
        Reason::ParentGrant {
            run: RunId::new("outer").unwrap()
        }
    );
}

#[test]
fn a_lowered_kernel_limit_caps_combined_grants_while_siblings_are_idle() {
    let outer = parent();
    let held = child(&outer, "held", 2, 1, 4);
    let ask = child(&outer, "ask", 3, 1, 3);
    let mut waiters = waiting(vec![ask]);
    waiters[0].bounds.push(Bound {
        dir: "/parent".into(),
        read: Ok(CgroupMemory {
            max: 6 * GIB,
            used: 0,
        }),
    });
    let machine = machine();
    let plan = plan(
        &budget(&machine),
        &machine,
        &[live(outer, 4), live(held, 1)],
        &waiters,
        100,
    );
    assert_eq!(
        reason(&plan, "ask"),
        Reason::Memory {
            need: 3 * GIB,
            free: 2 * GIB
        }
    );
}

#[test]
fn a_live_child_without_its_exact_parent_still_charges_the_machine() {
    let outer = parent();
    let orphan = child(&outer, "orphan", 3, 4, 8);
    let mut successor = outer.clone();
    successor.seq = 4;
    let elsewhere = ticket("elsewhere", "outside", Class::Suite, (16, 16), 8, 0);
    let plan = run(
        &machine(),
        &[live(orphan, 4), live(successor, 4)],
        vec![elsewhere],
    );
    assert_eq!(
        reason(&plan, "elsewhere"),
        Reason::Threads { need: 16, free: 12 }
    );
}

#[test]
fn a_child_inside_its_live_parents_grant_names_that_parent() {
    let outer = parent();
    let inner = child(&outer, "inner", 3, 2, 4);
    let held = |leases: &[Live]| {
        crate::schedule::holding_parent(&inner, leases)
            .map(|parent| parent.lease.ticket.who.project.clone())
    };
    let both = [live(outer.clone(), 4), live(inner.clone(), 2)];
    assert_eq!(held(&both).as_deref(), Some("outer-project"));
    assert!(!crate::schedule::machine_charge(&inner, &both));
    assert!(crate::schedule::holding_parent(&outer, &both).is_none());
    let alone = [live(inner.clone(), 2)];
    assert_eq!(held(&alone), None);
    assert!(crate::schedule::machine_charge(&inner, &alone));
}

#[test]
fn the_machine_charge_and_the_child_ledger_agree_that_a_later_parent_holds_nothing() {
    let outer = parent();
    let inner = child(&outer, "inner", 3, 2, 4);
    let mut late = child(&outer, "late", 3, 2, 4);
    late.seq = outer.seq;
    let leases = [
        live(outer.clone(), 4),
        live(inner.clone(), 2),
        live(late.clone(), 2),
    ];
    let mut ledger = super::super::child::Children::default();
    ledger.take(&outer, 4, 8);
    assert!(!crate::schedule::machine_charge(&inner, &leases));
    assert!(!ledger.charges_machine(&inner));
    assert!(crate::schedule::holding_parent(&late, &leases).is_none());
    assert!(crate::schedule::machine_charge(&late, &leases));
    assert!(ledger.charges_machine(&late));
}

#[test]
fn the_parents_own_use_and_idle_children_cannot_commit_the_same_bytes() {
    let mut outer = parent();
    outer.ask.memory = 4 * GIB;
    let room = [(outer.registration(), Ok(3 * GIB))].into();
    let first = child(&outer, "first", 2, 1, 2);
    let second = child(&outer, "second", 3, 1, 2);
    let m = machine();
    let plan = plan_with_child_rooms(
        &budget(&m),
        &m,
        &[live(outer, 4)],
        &waiting(vec![first, second]),
        10,
        &[],
        &room,
    );
    assert_eq!(granted(&plan), vec![("first".into(), 1)]);
    assert_eq!(
        reason(&plan, "second"),
        Reason::Memory {
            need: 2 * GIB,
            free: GIB
        }
    );
}

#[test]
fn a_compiler_loan_charges_siblings_without_increasing_the_borrowers_grant() {
    let outer = parent();
    let compiler = child(&outer, "compiler", 2, 1, 2);
    let peer = child(&outer, "peer", 3, 1, 1);
    let grandchild = child(&compiler, "grandchild", 4, 2, 1);
    let mut live = vec![live(outer, 4), live(compiler.clone(), 1)];
    let machine = machine();
    assert_eq!(
        compiler_room(&budget(&machine), &machine, &live, &[], &compiler, 3),
        3
    );
    live[1].compiler_threads = 3;
    let charged = run(&machine, &live, vec![peer.clone(), grandchild]);
    assert_eq!(
        reason(&charged, "peer"),
        Reason::Threads { need: 1, free: 0 }
    );
    assert_eq!(
        reason(&charged, "grandchild"),
        Reason::Threads { need: 2, free: 1 }
    );

    live[1].compiler_threads = 0;
    let returned = run(&machine, &live, vec![peer]);
    assert_eq!(granted(&returned), vec![("peer".into(), 1)]);
}

#[test]
fn a_compiler_loan_fits_only_the_spare_parent_and_checkout_lanes() {
    let outer = parent();
    let mut compiler = child(&outer, "compiler", 2, 1, 2);
    compiler.checkout_cap.threads = Some(2);
    let mut sibling = child(&outer, "sibling", 3, 1, 1);
    sibling.who.worktree = "/another-checkout".into();
    let machine = machine();
    assert_eq!(
        compiler_room(
            &budget(&machine),
            &machine,
            &[live(outer, 4), live(compiler.clone(), 1), live(sibling, 1)],
            &[],
            &compiler,
            3,
        ),
        1,
    );
}
