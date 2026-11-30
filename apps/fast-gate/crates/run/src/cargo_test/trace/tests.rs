use super::*;

const VERSION: &str = "fast-gate-cargo-version cargo fixture";

fn running() -> Trace {
    let mut trace = Trace::new(Mode::Run(Programs::default()), DocPolicy::Cargo);
    trace.read(VERSION);
    trace
}

fn stage(trace: &Trace) -> &Stage {
    match &trace.phase {
        Phase::Observing { stage, .. } => stage,
        phase => panic!("expected an observed phase, got {phase:?}"),
    }
}

const BUILT: &str = r#"{"reason":"build-finished","success":true}"#;
const DOC: &str = r#"{"fast_gate_doctests":"library","selected":true}"#;
const START: &str = r#"{"type":"suite","event":"started","test_count":0}"#;
const CLOSE: &str =
    r#"{"type":"suite","event":"ok","passed":0,"failed":0,"ignored":0,"measured":0}"#;
const DOC_END: &str = r#"{"fast_gate_doctests_end":"library"}"#;

#[test]
fn only_a_version_opens_the_build_phase() {
    let mut missing = Trace::new(Mode::Run(Programs::default()), DocPolicy::Cargo);
    assert!(matches!(missing.phase, Phase::AwaitingVersion));
    missing.read(BUILT);
    assert!(matches!(missing.phase, Phase::Invalid { .. }));
    assert_eq!(missing.version(), None);
    missing.read(VERSION);
    assert_eq!(missing.version(), None);

    let mut ready = running();
    assert!(matches!(stage(&ready), Stage::Building));
    ready.read(VERSION);
    assert_eq!(ready.version(), Some("cargo fixture"));
    assert!(ready.fault().unwrap().contains("duplicated"));
}

#[test]
fn a_binary_is_named_by_its_artifact_and_returns_to_between_at_suite_end() {
    let mut trace = running();
    trace.read(r#"{"reason":"build-script-executed"}"#);
    trace.read(r#"{"reason":"compiler-artifact","profile":{"test":true},"target":{"name":"my-name","kind":["lib"]},"package_id":"path+file:///p#package@0.1.0","executable":"/test/bin"}"#);
    assert!(matches!(stage(&trace), Stage::Building));
    trace.read(BUILT);
    trace.read(r#"{"fast_gate_binary":"/test/bin","selected":true}"#);
    trace.read(r#"{"type":"suite","event":"started","test_count":1}"#);
    trace.read(r#"{"type":"test","name":"one","event":"started"}"#);
    let row = trace.read(r#"{"type":"test","name":"one","event":"ok","exec_time":0.1}"#);
    assert!(matches!(row, Line::Case(row) if row.id.0 == "package one"));
    trace.read(r#"{"type":"suite","event":"ok","passed":1,"failed":0,"ignored":0,"measured":0}"#);
    assert!(matches!(stage(&trace), Stage::Between));
    assert!(trace.complete());
}

#[test]
fn an_excluded_program_never_opens_a_suite() {
    let mut trace = Trace::new(
        Mode::Run(Programs {
            doc_packages: Some(BTreeSet::from(["other".into()])),
            ..Programs::default()
        }),
        DocPolicy::Automatic,
    );
    for line in [
        VERSION,
        BUILT,
        r#"{"fast_gate_doctests":"library","selected":false}"#,
    ] {
        trace.read(line);
    }
    assert!(matches!(stage(&trace), Stage::Between));
    trace.read(START);
    assert!(matches!(trace.phase, Phase::Invalid { .. }));
}

#[test]
fn discovery_collects_the_configured_ignore_policy_and_rejects_run_events() {
    let mut trace = Trace::new(Mode::Discover(RunIgnored::Only), DocPolicy::Cargo);
    for line in [
        VERSION,
        BUILT,
        DOC,
        r#"{"type":"suite","event":"discovery"}"#,
        r#"{"type":"test","name":"regular","event":"discovered","ignore":false}"#,
        r#"{"type":"test","name":"ignored","event":"discovered","ignore":true}"#,
        r#"{"type":"suite","event":"completed","tests":2,"benchmarks":0}"#,
        DOC_END,
    ] {
        trace.read(line);
    }
    assert!(trace.complete());
    assert_eq!(
        trace.listed.into_keys().collect::<Vec<_>>(),
        [CaseId("library::doctest ignored".into())]
    );

    let mut wrong = Trace::new(Mode::Discover(RunIgnored::All), DocPolicy::Cargo);
    for line in [VERSION, BUILT, DOC, START] {
        wrong.read(line);
    }
    assert!(wrong.fault().unwrap().contains("unsupported event"));
}

#[test]
fn build_marker_open_and_close_account_for_a_suite() {
    let mut trace = running();
    trace.read(BUILT);
    assert!(matches!(stage(&trace), Stage::Between));
    trace.read(DOC);
    assert!(matches!(stage(&trace), Stage::Named(_)));
    trace.read(START);
    assert!(matches!(stage(&trace), Stage::Active(..)));
    assert!(!trace.complete());
    trace.read(CLOSE);
    assert!(matches!(stage(&trace), Stage::BetweenDocSuites(_)));
    assert!(!trace.complete());
    trace.read(DOC_END);
    assert!(matches!(stage(&trace), Stage::Between));
    assert!(trace.complete());
}

#[test]
fn rustdoc_can_open_another_suite_after_a_complete_one() {
    let mut trace = running();
    for line in [BUILT, DOC, START, CLOSE, START, CLOSE, DOC_END] {
        trace.read(line);
    }
    assert!(trace.complete());
}

#[test]
fn rustdoc_cannot_close_while_its_second_suite_is_still_open() {
    let mut trace = running();
    for line in [BUILT, DOC, START, CLOSE, START, DOC_END] {
        trace.read(line);
    }
    assert!(matches!(trace.phase, Phase::Invalid { .. }));
}

#[test]
fn a_second_marker_never_hides_a_missing_closing_event() {
    let mut trace = running();
    for line in [
        BUILT,
        DOC,
        START,
        r#"{"fast_gate_doctests":"other","selected":true}"#,
    ] {
        trace.read(line);
    }
    assert!(matches!(trace.phase, Phase::Invalid { .. }));
    assert!(trace.fault().unwrap().contains("out of order"));
}

#[test]
fn a_declared_zero_case_suite_cannot_close_with_a_pass() {
    let mut trace = running();
    for line in [
        BUILT,
        DOC,
        START,
        r#"{"type":"suite","event":"ok","passed":1,"failed":0,"ignored":0,"measured":0}"#,
    ] {
        trace.read(line);
    }
    assert!(!trace.complete());
    assert!(trace.fault().unwrap().contains("closing counts"));
}

#[test]
fn a_proven_build_failure_never_opens_a_harness() {
    let mut trace = running();
    trace.read(r#"{"reason":"build-finished","success":false}"#);
    assert!(trace.built_failed());
    trace.read(DOC);
    assert!(matches!(trace.phase, Phase::Invalid { .. }));
}
