use super::*;
use fast_gate_cache::ordinary::SampleRate;
use fast_gate_home::{Located, Source};
use fast_gate_observe::{InputKind, ordinary::declared_input};

#[test]
fn review_regression_ctl_disables_the_pass_on_exit_one() {
    disagrees("exit 1", |status| assert_eq!(status.code(), Some(1)));
}

#[test]
fn review_regression_ctl_disables_the_pass_on_sigabrt() {
    disagrees("ulimit -c 0; kill -ABRT $$", |status| {
        assert_eq!(status.signal(), Some(6));
        assert_eq!(exit_code(status), 134);
    });
}

fn disagrees(script: &str, check_status: impl FnOnce(ExitStatus)) {
    let source = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let home = Home::open(&Located {
        path: storage.path().into(),
        source: Source::Default,
    })
    .unwrap();
    let project = ProjectId::explicit("ctl-sample-review").unwrap();
    let results = Results::open(&home, &project).unwrap();
    let path = source.path().join("input");
    std::fs::write(&path, "stable").unwrap();
    let input = declared_input(source.path(), path, InputKind::Content).unwrap();
    results
        .remember(source.path(), "test", "selector", "previous", vec![input])
        .unwrap();
    let lookup = |results: &Results, rate| {
        results.lookup(
            source.path(),
            "test",
            "selector",
            SampleRate::from_basis_points(rate).unwrap(),
        )
    };
    assert!(matches!(lookup(&results, 10_000), Lookup::Sample(_)));

    let command = ["/bin/sh", "-c", script].map(OsString::from);
    check_status(sample(results, "test", &command, "previous").unwrap());

    let reopened = Results::open(&home, &project).unwrap();
    assert!(
        matches!(lookup(&reopened, 0), Lookup::Disabled),
        "the stale pass is still reusable"
    );
}

#[test]
fn recompiled_cargo_units_keep_their_disabled_marker_name() {
    assert_eq!(
        unit_name("fast_gate_sample-ff9459a611ab09d0"),
        "fast_gate_sample"
    );
    assert_eq!(
        unit_name("fast_gate_sample-0123456789abcdef"),
        "fast_gate_sample"
    );
    assert_eq!(unit_name("custom-harness"), "custom-harness");
}

#[test]
fn only_the_fixture_packages_bypass_the_outer_tracer() {
    assert!(uses_own_tracer(Some("fast-gate"), "integration"));
    assert!(uses_own_tracer(Some("fast-gate-cache"), "fast_gate_cache"));
    assert!(uses_own_tracer(
        Some("fast-gate-observe"),
        "fast_gate_observe"
    ));
    assert!(!uses_own_tracer(Some("fast-gate-select"), "integration"));
}
