use super::*;
use crate::session::target::Outcome;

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
