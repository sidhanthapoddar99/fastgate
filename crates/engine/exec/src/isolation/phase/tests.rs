use super::*;
use crate::capabilities::Limit;
use crate::isolation::stop::{StopSent, StopStep};
use std::time::Duration;

const GRACE: Duration = Duration::from_secs(10);

fn applied() -> Applied {
    Applied {
        swap_off: Limit::Kernel(()),
        ..Applied::not_asked()
    }
}

/// Each state's row in the table. A new variant fails to compile here until it has one.
fn state_index(phase: &UnitPhase) -> usize {
    match phase {
        UnitPhase::Creating => 0,
        UnitPhase::Armed(_) => 1,
        UnitPhase::Populated => 2,
        UnitPhase::Draining => 3,
        UnitPhase::Stopping(_) => 4,
        UnitPhase::Retired(_) => 5,
        UnitPhase::Lost(_) => 6,
        UnitPhase::Failed(_) => 7,
    }
}

fn event_index(event: &UnitEvent) -> usize {
    match event {
        UnitEvent::Created(_) => 0,
        UnitEvent::CreateFailed(_) => 1,
        UnitEvent::Released => 2,
        UnitEvent::LeaderExited => 3,
        UnitEvent::StopAsked { .. } => 4,
        UnitEvent::Stop(_) => 5,
        UnitEvent::Census { .. } => 6,
        UnitEvent::LeftoversAt(_) => 7,
        UnitEvent::Deadline => 8,
    }
}

fn outcome(from: &UnitPhase, result: Result<UnitPhase, Illegal>) -> &'static str {
    match result {
        Err(_) => "illegal",
        Ok(to) if &to == from => "same",
        Ok(to) => to.name(),
    }
}

#[test]
fn every_unit_move_is_in_the_table_and_the_table_is_complete() {
    let at = Instant::now();
    let polite = StopPlan::ask(StopReason::Cancel, at)
        .advance(StopEvent::Sent(StopSent::Sent(StopStep::Polite)))
        .expect("polite step");
    let states = [
        UnitPhase::Creating,
        UnitPhase::Armed(applied()),
        UnitPhase::Populated,
        UnitPhase::Draining,
        UnitPhase::Stopping(polite),
        UnitPhase::Retired(Proof::Kernel),
        UnitPhase::Lost("fixture".into()),
        UnitPhase::Failed("fixture".into()),
    ];
    let events = [
        UnitEvent::Created(applied()),
        UnitEvent::CreateFailed("refused".into()),
        UnitEvent::Released,
        UnitEvent::LeaderExited,
        UnitEvent::StopAsked {
            reason: StopReason::Cancel,
            at,
        },
        UnitEvent::Stop(StopEvent::Tick {
            now: at,
            grace: GRACE,
        }),
        UnitEvent::Census {
            census: Census::Empty(Proof::Kernel),
            bar: Proof::Kernel,
        },
        UnitEvent::LeftoversAt(at),
        UnitEvent::Deadline,
    ];
    const I: &str = "illegal";
    let table: [[&str; 9]; 8] = [
        ["armed", "failed", I, I, I, I, I, I, I],
        [I, I, "populated", I, "stopping", I, "same", I, I],
        [I, I, I, "draining", "stopping", I, "same", I, I],
        [I, I, I, I, "stopping", I, "retired", "stopping", "lost"],
        [I, I, I, I, I, "same", "retired", I, "lost"],
        [I; 9],
        [I; 9],
        [I; 9],
    ];
    for state in &states {
        for event in &events {
            let expected = table[state_index(state)][event_index(event)];
            let got = outcome(state, state.clone().advance(event.clone()));
            assert_eq!(got, expected, "{} on {}", state.name(), event.name());
        }
    }
    assert_eq!(states.len(), table.len());
    assert_eq!(events.len(), table[0].len());
}

#[test]
fn only_a_census_that_meets_the_backends_bar_retires_a_unit() {
    let observed = UnitEvent::Census {
        census: Census::Empty(Proof::Observed),
        bar: Proof::Kernel,
    };
    assert_eq!(
        UnitPhase::Draining.advance(observed),
        Ok(UnitPhase::Draining),
        "an observed proof is below a kernel bar"
    );
    for census in [
        Census::Populated { members: Some(2) },
        Census::Unreadable("fixture".into()),
    ] {
        let event = UnitEvent::Census {
            census,
            bar: Proof::Observed,
        };
        assert_eq!(UnitPhase::Draining.advance(event), Ok(UnitPhase::Draining));
    }
    let event = UnitEvent::Census {
        census: Census::Empty(Proof::Observed),
        bar: Proof::Observed,
    };
    assert_eq!(
        UnitPhase::Draining.advance(event),
        Ok(UnitPhase::Retired(Proof::Observed))
    );
}

#[test]
fn a_stop_moves_inside_the_stopping_phase_and_an_illegal_stop_move_is_refused() {
    let at = Instant::now();
    let stopping = UnitPhase::Populated
        .advance(UnitEvent::StopAsked {
            reason: StopReason::OverLimit,
            at,
        })
        .expect("stop asked");
    let hard = stopping
        .clone()
        .advance(UnitEvent::Stop(StopEvent::Sent(StopSent::Sent(
            StopStep::Hard,
        ))))
        .expect("hard step");
    assert!(matches!(
        hard,
        UnitPhase::Stopping(StopPlan::HardSent { .. })
    ));
    assert!(
        stopping
            .advance(UnitEvent::Stop(StopEvent::Sent(StopSent::Sent(
                StopStep::Polite
            ))))
            .is_err(),
        "a limit stop never starts polite"
    );
    let leftovers = UnitPhase::Draining
        .advance(UnitEvent::LeftoversAt(at))
        .expect("leftovers");
    assert_eq!(
        leftovers,
        UnitPhase::Stopping(StopPlan::ask(StopReason::Leftovers, at))
    );
}
