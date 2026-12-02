use super::*;
use fastgate_cache::ordinary::SampleRate;
use fastgate_home::{Located, Source};
use fastgate_observe::{InputKind, ordinary::declared_input};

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
    let attempt = results.begin("test").unwrap();
    results
        .remember(source.path(), &attempt, "selector", "previous", vec![input])
        .unwrap();
    let lookup = |results: &Results, rate| {
        results
            .lookup(
                source.path(),
                "test",
                "selector",
                SampleRate::from_basis_points(rate).unwrap(),
            )
            .decision()
    };
    assert!(matches!(lookup(&results, 10_000), Lookup::Sample(_)));

    let command = ["/bin/sh", "-c", script].map(OsString::from);
    let test = Binary {
        root: source.path(),
        cwd: source.path(),
        target: "test",
        command: &command,
        redactor: Redactor::default(),
    };
    check_status(sample(&results, &attempt, &test, "previous").unwrap());

    let reopened = Results::open(&home, &project).unwrap();
    assert!(
        matches!(lookup(&reopened, 0), Lookup::Disabled),
        "the stale pass is still reusable"
    );
}

#[test]
fn recompiled_cargo_units_keep_their_disabled_marker_name() {
    assert_eq!(
        unit_name("fastgate_sample-ff9459a611ab09d0"),
        "fastgate_sample"
    );
    assert_eq!(
        unit_name("fastgate_sample-0123456789abcdef"),
        "fastgate_sample"
    );
    assert_eq!(unit_name("custom-harness"), "custom-harness");
}

#[test]
fn only_the_fixture_packages_bypass_the_outer_tracer() {
    assert!(uses_own_tracer(Some("fastgate"), "integration"));
    assert!(uses_own_tracer(Some("fastgate-cache"), "fastgate_cache"));
    assert!(uses_own_tracer(
        Some("fastgate-observe"),
        "fastgate_observe"
    ));
    assert!(!uses_own_tracer(Some("fastgate-select"), "integration"));
}

#[test]
fn trace_policy_native_miss_preserves_verdict_and_stores_no_pass() {
    let source = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let home = Home::open(&Located {
        path: storage.path().into(),
        source: Source::Default,
    })
    .unwrap();
    let project = ProjectId::explicit("ctl-native-policy").unwrap();
    let results = Results::open(&home, &project).unwrap();
    let command = [
        OsString::from("/bin/sh"),
        OsString::from("-ec"),
        OsString::from(
            r#"tracer() {
                while read -r field value; do
                    if [ "$field" = TracerPid: ]; then printf '%s\n' "$value"; return; fi
                done <"$1"
                return 1
            }
            child=$(tracer /proc/self/status)
            parent=$(tracer "/proc/$1/status")
            test "$child" = "$parent""#,
        ),
        OsString::from("assert-same-tracer"),
        OsString::from(std::process::id().to_string()),
    ];
    let test = Binary {
        root: source.path(),
        cwd: source.path(),
        target: "fastgate/package/unit",
        command: &command,
        redactor: Redactor::default(),
    };
    let history = results.trace_history(test.root, test.target, &command[1..]);
    history.observe(TraceObservation::Traced {
        millis: 1000,
        stored: false,
    });
    let TraceDecision::Native(reason) = history.on_miss() else {
        panic!("expected a native run")
    };
    let (text, json) = native_note(test.target, reason);
    assert!(text.contains("running natively without a trace"));
    assert_eq!(json["binary"], test.target);
    assert_eq!(json["reason"], reason);
    let status = test
        .miss(
            &results,
            &results.begin(test.target).unwrap(),
            "unused-selector",
            None,
            &history,
            "lookup missed",
        )
        .unwrap();
    assert!(status.success());
    assert!(matches!(
        results
            .lookup(
                test.root,
                test.target,
                "unused-selector",
                SampleRate::DEFAULT
            )
            .decision(),
        Lookup::Miss(_)
    ));
}
