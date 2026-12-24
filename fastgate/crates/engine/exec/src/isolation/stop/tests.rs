use super::*;
use std::collections::BTreeSet;

const GRACE: Duration = Duration::from_secs(10);

/// Every state the table must cover. Adding a variant fails to compile here until it has a row.
fn state_index(plan: &StopPlan) -> usize {
    match plan {
        StopPlan::Asked { .. } => 0,
        StopPlan::PoliteSent { .. } => 1,
        StopPlan::HardSent { .. } => 2,
        StopPlan::Unkillable { .. } => 3,
    }
}

fn event_index(event: &StopEvent) -> usize {
    match event {
        StopEvent::Sent(_) => 0,
        StopEvent::Tick { .. } => 1,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum To {
    Same,
    Polite,
    Hard,
    Unkillable,
    Illegal,
}

#[test]
fn every_stop_move_is_in_the_table_and_the_table_is_complete() {
    let at = Instant::now();
    let tick = |after: Duration| StopEvent::Tick {
        now: at + after,
        grace: GRACE,
    };
    let sent = |step| StopEvent::Sent(StopSent::Sent(step));
    let missing = |step| {
        StopEvent::Sent(StopSent::Unavailable {
            step,
            why: "no such step",
        })
    };
    let polite = StopPlan::ask(StopReason::Cancel, at);
    let hard = StopPlan::ask(StopReason::OverLimit, at);
    let owner_gone = StopPlan::ask(StopReason::OwnerGone, at);
    let polite_sent = StopPlan::PoliteSent {
        reason: StopReason::Cancel,
        at,
    };
    let hard_sent = StopPlan::HardSent {
        reason: StopReason::Cancel,
        at,
    };
    let unkillable = StopPlan::Unkillable {
        reason: StopReason::Cancel,
    };
    let rows = [
        (polite, sent(StopStep::Polite), To::Polite),
        (polite, sent(StopStep::Hard), To::Illegal),
        (polite, missing(StopStep::Polite), To::Hard),
        (polite, missing(StopStep::Hard), To::Illegal),
        (polite, tick(GRACE * 3), To::Illegal),
        (hard, sent(StopStep::Hard), To::Hard),
        (hard, sent(StopStep::Polite), To::Illegal),
        (hard, missing(StopStep::Polite), To::Illegal),
        (owner_gone, sent(StopStep::Hard), To::Hard),
        (owner_gone, sent(StopStep::Polite), To::Illegal),
        (polite_sent, tick(GRACE), To::Same),
        (
            polite_sent,
            tick(GRACE + Duration::from_millis(1)),
            To::Hard,
        ),
        (polite_sent, sent(StopStep::Hard), To::Illegal),
        (hard_sent, tick(GRACE * 2), To::Same),
        (
            hard_sent,
            tick(GRACE * 2 + Duration::from_millis(1)),
            To::Unkillable,
        ),
        (hard_sent, sent(StopStep::Hard), To::Illegal),
        (unkillable, tick(GRACE * 3), To::Illegal),
        (unkillable, sent(StopStep::Hard), To::Illegal),
    ];
    let mut covered = BTreeSet::new();
    for (from, event, expected) in rows {
        covered.insert((state_index(&from), event_index(&event)));
        let to = match from.advance(event) {
            Err(_) => To::Illegal,
            Ok(next) if next == from => To::Same,
            Ok(StopPlan::PoliteSent { .. }) => To::Polite,
            Ok(StopPlan::HardSent { .. }) => To::Hard,
            Ok(StopPlan::Unkillable { .. }) => To::Unkillable,
            Ok(StopPlan::Asked { .. }) => panic!("no move returns to asked"),
        };
        assert_eq!(to, expected, "{} on {}", from.name(), event.name());
    }
    for state in 0..4 {
        for event in 0..2 {
            assert!(covered.contains(&(state, event)), "({state}, {event})");
        }
    }
}

#[test]
fn each_escalation_counts_from_the_step_before_it() {
    let at = Instant::now();
    let plan = StopPlan::ask(StopReason::Cancel, at)
        .advance(StopEvent::Sent(StopSent::Sent(StopStep::Polite)))
        .expect("polite step");
    // A stop that gives its processes longer to end than a kill needs.
    let killed = at + GRACE * 5;
    let tick = |now, grace| StopEvent::Tick { now, grace };
    let hard = plan.advance(tick(killed, GRACE * 4)).expect("hard step");
    let reason = StopReason::Cancel;
    assert_eq!(hard, StopPlan::HardSent { reason, at: killed });
    let same = hard.advance(tick(killed + GRACE * 2, GRACE));
    assert_eq!(same.expect("still waiting"), hard);
    let late = killed + GRACE * 2 + Duration::from_millis(1);
    let gone = hard.advance(tick(late, GRACE)).expect("give up");
    assert_eq!(gone.reason(), StopReason::Cancel);
    assert!(matches!(gone, StopPlan::Unkillable { .. }));
}

#[test]
fn a_limit_kills_at_once_and_anything_else_asks_first() {
    for (reason, first) in [
        (StopReason::Cancel, StopStep::Polite),
        (StopReason::Trouble, StopStep::Polite),
        (StopReason::Leftovers, StopStep::Polite),
        (StopReason::OverLimit, StopStep::Hard),
    ] {
        assert_eq!(reason.first(), first, "{reason:?}");
    }
}
