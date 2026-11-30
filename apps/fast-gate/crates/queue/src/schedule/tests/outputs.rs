use super::{GIB, live, ticket, waiting};
use crate::machine::Machine;
use crate::model::{Budget, Class, Priority, RunId};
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
    let first = ticket("first", "p", Class::Suite, (2, 2), 4, 100);
    let second = ticket("second", "p", Class::Suite, (2, 2), 4, 101);
    let mut landing = ticket("landing", "other", Class::Suite, (2, 2), 4, 0);
    landing.who.priority = Priority::Landing;
    let held = OutputDebit {
        project: "p".into(),
        checkout: "/w".into(),
        readers: [first.run.clone(), second.run.clone()].into(),
        retained_ram: 2 * GIB,
        reader_threads: 2,
        reader_memory: 4 * GIB,
    };
    let requests = waiting(vec![landing.clone(), second.clone()]);
    let plan = plan_with_outputs(&budget, &machine, &[], &requests, 400, &[held]);
    assert!(
        matches!(plan.verdict(&second.run), Some(Verdict::Granted { memory, .. }) if *memory == 4 * GIB)
    );
    assert!(matches!(
        plan.verdict(&landing.run),
        Some(Verdict::Waits {
            reason: Reason::Memory { .. } | Reason::Floor { .. },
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
            project: "p".into(),
            checkout: "/w".into(),
            readers: [second.run.clone()].into(),
            retained_ram: 2 * GIB,
            reader_threads: 0,
            reader_memory: 0,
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
