use super::{GIB, live, ticket, waiting};
use crate::jobs::output::GenerationId;
use crate::machine::Machine;
use crate::model::{Budget, Class, LockMode, Priority, Registration, RunId, Ticket};
use crate::schedule::{Reason, Verdict, plan_with_outputs};
use crate::store::OutputDebit;

#[test]
fn a_landing_waiter_cannot_take_the_last_readers_funded_room() {
    let machine = Machine::fixed(4, 8 * GIB, 8 * GIB);
    let budget = Budget {
        threads: 4,
        memory: 8 * GIB,
        floor: 0,
        reserve_threads: 0,
        reserve_memory: 0,
        lane_threads: 0,
        lane_memory: 0,
        starve_after_ms: 100,
    };
    let mut first = ticket("first", "p", Class::Suite, (2, 2), 4, 100);
    let mut second = ticket("second", "p", Class::Suite, (2, 2), 4, 101);
    let mut landing = ticket("landing", "other", Class::Suite, (2, 2), 4, 0);
    landing.who.priority = Priority::Landing;
    let generation = generation("prepare");
    expect_lock(&mut first, &generation);
    expect_lock(&mut second, &generation);
    landing
        .ask
        .locks
        .insert("registry".into(), LockMode::Exclusive);
    let held = OutputDebit {
        producer: None,
        parent: None,
        generation: generation.clone(),
        project: "p".into(),
        checkout: "/w".into(),
        readers: [first.run.clone(), second.run.clone()].into(),
        retained_ram: 2 * GIB,
        reader_threads: 2,
        reader_memory: 4 * GIB,
        reader_locks: [("registry".into(), LockMode::Exclusive)].into(),
    };
    let requests = waiting(vec![landing.clone(), second.clone()]);
    let plan = plan_with_outputs(&budget, &machine, &[], &requests, 400, &[held]);
    assert!(
        matches!(plan.verdict(&second.run), Some(Verdict::Granted { memory, .. }) if *memory == 4 * GIB)
    );
    assert!(matches!(
        plan.verdict(&landing.run),
        Some(Verdict::Waits {
            reason: Reason::Lock { .. },
            ..
        })
    ));

    let plan = plan_with_outputs(
        &budget,
        &machine,
        &[live(first, 2)],
        &requests,
        400,
        &[OutputDebit {
            producer: None,
            parent: None,
            generation,
            project: "p".into(),
            checkout: "/w".into(),
            readers: [second.run.clone()].into(),
            retained_ram: 2 * GIB,
            reader_threads: 0,
            reader_memory: 0,
            reader_locks: [("registry".into(), LockMode::Exclusive)].into(),
        }],
    );
    assert!(matches!(
        plan.verdict(&second.run),
        Some(Verdict::Waits { .. })
    ));
    let no_charge = plan_with_outputs(&budget, &machine, &[], &requests, 400, &[]);
    assert!(matches!(
        no_charge.verdict(&RunId::new("landing").unwrap()),
        Some(Verdict::Granted { .. })
    ));
}

fn generation(producer: &str) -> GenerationId {
    GenerationId::planned(
        Registration {
            run: RunId::new("invocation").unwrap(),
            seq: 1,
            ledger_root: None,
        },
        RunId::new(producer).unwrap(),
    )
}

fn expect_lock(reader: &mut Ticket, generation: &GenerationId) {
    reader.output_bindings.reads.push(generation.clone());
    reader
        .ask
        .locks
        .insert("registry".into(), LockMode::Exclusive);
}

#[test]
fn a_fan_in_readers_live_grant_draws_from_only_one_reserve() {
    let first = generation("first-prepare");
    let second = generation("second-prepare");
    let mut reader = ticket("reader", "p", Class::Suite, (2, 2), 4, 101);
    reader.output_bindings.reads = vec![first.clone(), second.clone()];
    let mut holds = [first, second].map(|generation| OutputDebit {
        producer: None,
        parent: None,
        generation,
        project: "p".into(),
        checkout: "/w".into(),
        readers: [reader.run.clone()].into(),
        retained_ram: 0,
        reader_threads: 2,
        reader_memory: 4 * GIB,
        reader_locks: Default::default(),
    });
    let leases = [live(reader, 2)];
    for hold in &mut holds {
        hold.account_readers(&leases);
    }
    assert_eq!(holds[0].reader_memory, 0);
    assert_eq!(holds[0].reader_threads, 0);
    assert_eq!(holds[1].reader_memory, 4 * GIB);
    assert_eq!(holds[1].reader_threads, 2);
}

#[test]
fn retained_outputs_and_funded_readers_draw_from_the_same_parent_budget() {
    let machine = Machine::fixed(8, 16 * GIB, 16 * GIB);
    let budget = Budget {
        threads: 8,
        memory: 16 * GIB,
        floor: 0,
        reserve_threads: 0,
        reserve_memory: 0,
        lane_threads: 0,
        lane_memory: 0,
        starve_after_ms: 100,
    };
    let mut outer = ticket("outer", "outer", Class::Suite, (4, 4), 8, 10);
    outer.seq = 1;
    let parent = outer.registration();
    let id = generation("prepare");
    let mut reader = ticket("reader", "inner", Class::Suite, (2, 2), 4, 20);
    reader.seq = 2;
    reader.parent = Some(parent.clone());
    expect_lock(&mut reader, &id);
    let mut sibling = ticket("sibling", "sibling", Class::Suite, (1, 1), 3, 21);
    sibling.seq = 3;
    sibling.parent = Some(parent.clone());
    let outside = ticket("outside", "outside", Class::Suite, (4, 4), 8, 22);
    let hold = OutputDebit {
        producer: None,
        parent: Some(parent),
        generation: id,
        project: "inner".into(),
        checkout: "/w".into(),
        readers: [reader.run.clone()].into(),
        retained_ram: 2 * GIB,
        reader_threads: 2,
        reader_memory: 4 * GIB,
        reader_locks: [("registry".into(), LockMode::Exclusive)].into(),
    };
    let waiters = waiting(vec![reader, sibling, outside]);
    let plan = plan_with_outputs(&budget, &machine, &[live(outer, 4)], &waiters, 25, &[hold]);
    assert_eq!(
        super::granted(&plan),
        vec![("reader".into(), 2), ("outside".into(), 4)]
    );
    assert_eq!(
        super::reason(&plan, "sibling"),
        Reason::Memory {
            need: 3 * GIB,
            free: 2 * GIB
        }
    );
}

#[test]
fn funded_output_stays_charged_until_its_exact_producer_reacquires() {
    let machine = Machine::fixed(4, 8 * GIB, 8 * GIB);
    let budget = Budget {
        threads: 4,
        memory: 8 * GIB,
        floor: 0,
        reserve_threads: 0,
        reserve_memory: 0,
        lane_threads: 0,
        lane_memory: 0,
        starve_after_ms: 600_000,
    };
    let generation = generation("prepare");
    let mut producer = ticket("prepare", "p", Class::Suite, (2, 2), 7, 100);
    producer.output_bindings.produces = Some(generation.clone());
    producer
        .ask
        .locks
        .insert("registry".into(), LockMode::Exclusive);
    let mut impostor = producer.clone();
    impostor.seq += 1;
    let mut outsider = ticket("outside", "other", Class::Suite, (2, 2), 4, 0);
    outsider.who.priority = Priority::Landing;
    outsider
        .ask
        .locks
        .insert("registry".into(), LockMode::Exclusive);
    let debit = OutputDebit {
        producer: Some(producer.registration()),
        parent: None,
        generation,
        project: "p".into(),
        checkout: "/w".into(),
        readers: Default::default(),
        retained_ram: 2 * GIB,
        reader_threads: 1,
        reader_memory: 4 * GIB,
        reader_locks: [("registry".into(), LockMode::Exclusive)].into(),
    };
    for (candidate, grants) in [(impostor, false), (producer, true)] {
        let waiters = waiting(vec![outsider.clone(), candidate.clone()]);
        let plan = plan_with_outputs(
            &budget,
            &machine,
            &[],
            &waiters,
            101,
            std::slice::from_ref(&debit),
        );
        assert!(matches!(
            plan.verdict(&outsider.run),
            Some(Verdict::Waits { .. })
        ));
        assert_eq!(
            matches!(plan.verdict(&candidate.run), Some(Verdict::Granted { .. })),
            grants
        );
    }
}
