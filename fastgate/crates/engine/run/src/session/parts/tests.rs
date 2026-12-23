use super::*;
use crate::session::Waits;
use crate::session::target::Outcome;
use std::time::Duration;

#[test]
fn successful_and_filtered_parts_keep_admission_open() {
    let mut state = Admission::Ready;
    state.advance("first", Outcome::Passed, true);
    assert_eq!(state, Admission::Ready);
    state.advance("second", Outcome::Filtered, true);
    assert_eq!(state, Admission::Ready);
}

#[test]
fn a_case_failure_obeys_fail_fast() {
    let mut state = Admission::Ready;
    state.advance("first", Outcome::Failed(StopReason::CaseFailure), false);
    assert_eq!(state, Admission::Ready);
    state.advance("second", Outcome::Failed(StopReason::CaseFailure), true);
    assert_eq!(
        state,
        Admission::Halted {
            part: "second",
            reason: StopReason::CaseFailure
        }
    );
}

#[test]
fn build_failures_and_unrunnable_parts_always_halt() {
    for reason in [StopReason::BuildFailure, StopReason::CouldNotRun] {
        for fail_fast in [false, true] {
            let mut state = Admission::Ready;
            state.advance("broken", Outcome::Failed(reason), fail_fast);
            assert_eq!(
                state,
                Admission::Halted {
                    part: "broken",
                    reason
                }
            );
        }
    }
}

#[test]
#[should_panic(expected = "a halted target cannot run another part")]
fn a_halted_run_cannot_admit_more_parts() {
    let mut state = Admission::Halted {
        part: "broken",
        reason: StopReason::BuildFailure,
    };
    state.advance("later", Outcome::Passed, false);
}

#[test]
fn parts_that_ran_one_after_another_add_up_what_they_waited() {
    let part = |name: &str, wall: u64, others: Option<u64>| {
        let ms = Duration::from_millis;
        let waits = Waits {
            others: others.map(ms),
            broker: others.map(|_| ms(1)),
        };
        let leaf = TargetReport {
            wall: ms(wall),
            waits,
            ..TargetReport::unmeasured(name, TargetStatus::Passed, "/l".into(), "test")
        };
        Part::Observed(Box::new(leaf), None)
    };
    let waits = |parts: Vec<Part>| {
        let waits = report("t", parts).waits;
        [waits.others, waits.broker].map(|wait| wait.map(|wait| wait.as_millis()))
    };
    let measured = || vec![part("a", 9, Some(3)), part("b", 9, Some(4))];
    assert_eq!(waits(measured()), [Some(7), Some(2)]);
    // A part that reused its pass took no time.
    let reused = part("c", 0, None);
    let with = |more: Part| waits(measured().into_iter().chain([more]).collect());
    assert_eq!(with(reused), [Some(7), Some(2)]);
    assert_eq!(with(part("d", 9, None)), [None, Some(2)]);
}
