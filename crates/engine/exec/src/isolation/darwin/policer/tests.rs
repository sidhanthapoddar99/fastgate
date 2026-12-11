use super::*;
use std::collections::BTreeSet;

const BUDGET: u64 = 1000;

/// Every state the table must cover. Adding a variant fails to compile here until it has a row.
fn state_index(policer: &Policer) -> usize {
    match policer {
        Policer::Watching => 0,
        Policer::Over { .. } => 1,
        Policer::Killing { .. } => 2,
        Policer::Done => 3,
    }
}

fn event_index(event: &PolicerEvent<'_>) -> usize {
    match event {
        PolicerEvent::Sample(_) => 0,
        PolicerEvent::StopSent => 1,
        PolicerEvent::VictimRetired(_) => 2,
        PolicerEvent::LeaseEnding => 3,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum To {
    Same,
    Watching,
    Over(Victim),
    Killing(Victim),
    Done,
    Illegal,
}

#[test]
fn every_policer_move_is_in_the_table_and_the_table_is_complete() {
    let at = Instant::now();
    let under_targets = [Some(300), Some(400)];
    let over_targets = [Some(300), Some(900), None];
    let after_targets = [Some(800), None, None];
    let under = Sample {
        at,
        budget: BUDGET,
        total: 700,
        targets: &under_targets,
    };
    let over = Sample {
        at,
        budget: BUDGET,
        total: 1200,
        targets: &over_targets,
    };
    let still_over = Sample {
        at,
        budget: BUDGET,
        total: 1100,
        targets: &after_targets,
    };
    let watching = Policer::Watching;
    let over_state = Policer::Over {
        at,
        victim: Victim::Target(1),
        sampled: 1200,
    };
    let killing = Policer::Killing {
        victim: Victim::Target(1),
        sampled: 1200,
    };
    let done = Policer::Done;
    use PolicerEvent as E;
    let rows = [
        (watching, E::Sample(under), To::Same),
        (watching, E::Sample(over), To::Over(Victim::Target(1))),
        (watching, E::StopSent, To::Illegal),
        (watching, E::VictimRetired(under), To::Illegal),
        (watching, E::LeaseEnding, To::Done),
        (over_state, E::Sample(over), To::Same),
        (over_state, E::StopSent, To::Killing(Victim::Target(1))),
        (over_state, E::VictimRetired(under), To::Illegal),
        (over_state, E::LeaseEnding, To::Done),
        (killing, E::Sample(over), To::Same),
        (killing, E::StopSent, To::Illegal),
        (killing, E::VictimRetired(under), To::Watching),
        (
            killing,
            E::VictimRetired(still_over),
            To::Over(Victim::Target(0)),
        ),
        (killing, E::LeaseEnding, To::Done),
        (done, E::Sample(over), To::Same),
        (done, E::StopSent, To::Illegal),
        (done, E::VictimRetired(under), To::Illegal),
        (done, E::LeaseEnding, To::Same),
    ];
    let mut covered = BTreeSet::new();
    for (from, event, to) in rows {
        covered.insert((state_index(&from), event_index(&event)));
        let got = match from.advance(event) {
            Err(_) => To::Illegal,
            Ok(next) if next == from => To::Same,
            Ok(Policer::Watching) => To::Watching,
            Ok(Policer::Over { victim, .. }) => To::Over(victim),
            Ok(Policer::Killing { victim, .. }) => To::Killing(victim),
            Ok(Policer::Done) => To::Done,
        };
        assert_eq!(got, to, "{from:?} on {event:?}");
    }
    assert_eq!(covered.len(), 4 * 4, "a (state, event) pair has no row");
}

#[test]
fn the_victim_is_the_largest_target_and_the_first_on_a_tie() {
    assert_eq!(victim(&[Some(5), Some(9), Some(7)]), Victim::Target(1));
    assert_eq!(victim(&[Some(9), Some(9)]), Victim::Target(0));
    assert_eq!(victim(&[None, Some(1), None]), Victim::Target(1));
}

/// The memory no target holds, such as the coordinator's own, makes the whole lease the victim.
#[test]
fn with_no_target_holding_memory_the_lease_is_the_victim() {
    assert_eq!(victim(&[]), Victim::Lease);
    assert_eq!(victim(&[None, Some(0)]), Victim::Lease);
}

/// The first sample over the budget picks the victim; a sample at the budget is not over it.
#[test]
fn the_first_sample_over_the_budget_kills_and_one_at_it_does_not() {
    let targets = [Some(600), Some(400)];
    let at_budget = Sample {
        at: Instant::now(),
        budget: BUDGET,
        total: BUDGET,
        targets: &targets,
    };
    assert_eq!(
        Policer::Watching.advance(PolicerEvent::Sample(at_budget)),
        Ok(Policer::Watching)
    );
    let over = Sample {
        total: BUDGET + 1,
        ..at_budget
    };
    assert!(matches!(
        Policer::Watching.advance(PolicerEvent::Sample(over)),
        Ok(Policer::Over {
            victim: Victim::Target(0),
            sampled: 1001,
            ..
        })
    ));
}
