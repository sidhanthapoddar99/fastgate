use super::*;

const REFUSED: TraceObservation = TraceObservation::Traced {
    millis: 107_000,
    stored: false,
};
const STORED: TraceObservation = TraceObservation::Traced {
    millis: 62_000,
    stored: true,
};
const NATIVE: TraceObservation = TraceObservation::Native { millis: 31_000 };

#[test]
fn trace_policy_traces_without_history_and_bypasses_a_miss_streak() {
    assert_eq!(decide(&[]), TraceDecision::Trace);
    assert_eq!(decide(&[STORED]), TraceDecision::Trace);
    assert!(matches!(
        decide(&[STORED, STORED]),
        TraceDecision::Native(_)
    ));
    assert!(matches!(decide(&[REFUSED]), TraceDecision::Native(_)));
}

#[test]
fn trace_policy_compares_recent_hit_savings_to_measured_cost() {
    use TraceObservation::Hit;
    assert!(matches!(
        decide(&[STORED, Hit, NATIVE]),
        TraceDecision::Native(_)
    ));
    assert_eq!(
        decide(&[STORED, Hit, Hit, Hit, NATIVE]),
        TraceDecision::Trace
    );
    assert!(
        !pays(1, 2, 20, Some(19)),
        "cheap tests still pay for startup"
    );
    assert!(pays(1, 2, 1000, Some(990)));
}

#[test]
fn trace_policy_persists_a_bounded_window_and_probes_after_five_skips() {
    let dir = tempfile::tempdir().unwrap();
    let open = || TraceHistory {
        path: dir.path().join("history.json"),
    };
    open().observe(REFUSED);
    for _ in 0..SKIPS_BEFORE_PROBE {
        let history = open();
        assert!(matches!(history.on_miss(), TraceDecision::Native(_)));
        history.observe(NATIVE);
    }
    assert_eq!(open().on_miss(), TraceDecision::Probe);
    open().observe(STORED);
    assert_eq!(read(&open().path).len(), WINDOW);
    assert!(matches!(open().on_miss(), TraceDecision::Native(_)));
}
