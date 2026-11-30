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
