use super::*;

fn read(trace: &mut Trace, text: &str) -> Line {
    trace.read(text, false, RunIgnored::Default, None)
}

const BUILT: &str = r#"{"reason":"build-finished","success":true}"#;
const DOC: &str = r#"{"fast_gate_doctests":"library","selected":true}"#;
const START: &str = r#"{"type":"suite","event":"started","test_count":0}"#;
const CLOSE: &str =
    r#"{"type":"suite","event":"ok","passed":0,"failed":0,"ignored":0,"measured":0}"#;
const DOC_END: &str = r#"{"fast_gate_doctests_end":"library"}"#;

#[test]
fn build_marker_open_and_close_account_for_a_suite() {
    let mut trace = Trace::default();
    read(&mut trace, BUILT);
    assert!(matches!(trace.phase, Phase::Between));
    read(&mut trace, DOC);
    assert!(matches!(trace.phase, Phase::Named(_)));
    read(&mut trace, START);
    assert!(matches!(trace.phase, Phase::Active(..)));
    assert!(!trace.complete());
    read(&mut trace, CLOSE);
    assert!(matches!(trace.phase, Phase::Closed(_)));
    assert!(!trace.complete());
    read(&mut trace, DOC_END);
    assert!(matches!(trace.phase, Phase::Between));
    assert!(trace.complete());
}

#[test]
fn rustdoc_can_open_another_suite_after_a_complete_one() {
    let mut trace = Trace::default();
    for line in [BUILT, DOC, START, CLOSE, START, CLOSE, DOC_END] {
        read(&mut trace, line);
    }
    assert!(trace.complete());
}

#[test]
fn rustdoc_cannot_close_while_its_second_suite_is_still_open() {
    let mut trace = Trace::default();
    for line in [BUILT, DOC, START, CLOSE, START, DOC_END] {
        read(&mut trace, line);
    }
    assert!(matches!(trace.phase, Phase::Invalid));
}

#[test]
fn a_second_marker_never_hides_a_missing_closing_event() {
    let mut trace = Trace::default();
    for line in [
        BUILT,
        DOC,
        START,
        r#"{"fast_gate_doctests":"other","selected":true}"#,
    ] {
        read(&mut trace, line);
    }
    assert!(matches!(trace.phase, Phase::Invalid));
    assert!(trace.fault.unwrap().contains("out of order"));
}

#[test]
fn a_declared_zero_case_suite_cannot_close_with_a_pass() {
    let mut trace = Trace::default();
    for line in [
        BUILT,
        DOC,
        START,
        r#"{"type":"suite","event":"ok","passed":1,"failed":0,"ignored":0,"measured":0}"#,
    ] {
        read(&mut trace, line);
    }
    assert!(!trace.complete());
    assert!(trace.fault.unwrap().contains("closing counts"));
}

#[test]
fn a_proven_build_failure_never_opens_a_harness() {
    let mut trace = Trace::default();
    read(&mut trace, r#"{"reason":"build-finished","success":false}"#);
    assert!(trace.built_failed());
    read(&mut trace, DOC);
    assert!(matches!(trace.phase, Phase::Invalid));
}
