use super::*;

#[test]
fn a_sample_of_a_post_reset_pass_disables_that_generation() {
    use fastgate_observe::{InputKind, ordinary::declared_input};

    let fixture = Fixture::new();
    let root = fixture.root.path();
    let key = fixture.selector("runner", "stable");
    let tracked = root.join("tracked");
    let unrecorded = root.join("unrecorded");
    fs::write(&tracked, "stable").unwrap();
    fs::write(&unrecorded, "pass").unwrap();
    let inputs = vec![
        declared_input(root, tracked, InputKind::Content)
            .unwrap()
            .relative_to(root),
    ];
    let native = || {
        Command::new("/bin/sh")
            .args(["-c", "test \"$(cat unrecorded)\" = pass"])
            .current_dir(root)
            .status()
            .unwrap()
    };

    let before_reset = fixture.attempt();
    reenable(&fixture);
    assert!(native().success());
    fixture
        .results
        .remember(root, &fixture.attempt(), &key, "post-reset", inputs.clone())
        .unwrap();
    fs::write(unrecorded, "fail").unwrap();
    let lookup = |rate| {
        fixture
            .results
            .lookup_declared(root, "t", &key, SampleRate(rate), &inputs)
    };
    let (attempt, sampled) = lookup(10_000).into_attempt().unwrap();
    assert!(matches!(sampled, Lookup::Sample(id) if id == "post-reset"));
    assert_ne!(before_reset.reset, attempt.reset);
    assert_eq!(native().code(), Some(1));
    fixture
        .results
        .disable(&attempt, "sampled verdict disagreed")
        .unwrap();
    assert!(
        matches!(lookup(0).decision(), Lookup::Disabled),
        "the bad post-reset pass remains reusable"
    );
}

#[test]
fn a_reset_refuses_an_in_flight_pass() {
    use fastgate_observe::{InputKind, ordinary::declared_input};

    let fixture = Fixture::new();
    let root = fixture.root.path();
    let key = fixture.selector("runner", "stable");
    let path = root.join("input");
    fs::write(&path, "unchanged").unwrap();
    let input = declared_input(root, path, InputKind::Content)
        .unwrap()
        .relative_to(root);
    let attempt = fixture.attempt();
    let finish_pass = || {
        fixture
            .results
            .remember(root, &attempt, &key, "in-flight", vec![input])
    };

    reenable(&fixture);

    assert!(finish_pass().is_err(), "a pre-reset pass was published");
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Miss(_)));
}

#[test]
fn a_reset_refuses_an_in_flight_sample_disable() {
    let fixture = Fixture::new();
    let key = fixture.selector("runner", "stable");
    remember_fixture(&fixture, &key, "sampled");
    let (attempt, sampled) = fixture
        .results
        .lookup_verified(fixture.root.path(), "t", &key, SampleRate(10_000), |_| {
            Ok(())
        })
        .into_attempt()
        .unwrap();
    assert!(matches!(sampled, Lookup::Sample(origin) if origin == "sampled"));
    let finish_sample = || fixture.results.disable(&attempt, "late sample disagreed");

    reenable(&fixture);

    assert!(
        !finish_sample().unwrap(),
        "a pre-reset sample disabled reuse"
    );
    assert!(matches!(fixture.lookup(&key, 0), Lookup::Miss(_)));
}

#[test]
fn native_evidence_cannot_publish_or_disable_after_its_generation_is_reset() {
    use fastgate_observe::{InputKind, ordinary::declared_input};

    let f = Fixture::new();
    let root = f.root.path();
    let key = f.selector("native-checker", "value");
    let path = root.join("input");
    fs::write(&path, b"unchanged").unwrap();
    let inputs = vec![
        declared_input(root, path, InputKind::NativeContent)
            .unwrap()
            .relative_to(root),
    ];
    let save = |id, reset: &ResetToken| {
        f.results.remember_native(
            root,
            "t",
            &key,
            id,
            inputs.clone(),
            NativeEvidence {
                coverage: Coverage {
                    files: 2,
                    checked: 2,
                },
                reset: reset.clone(),
            },
        )
    };
    let lookup = || {
        f.results
            .native_pass(root, &key)
            .lookup("t", SampleRate(0), &inputs)
            .decision()
    };

    let old = f.attempt().into_reset_token();
    save("disputed", &old).unwrap();
    assert!(matches!(lookup(), Lookup::Hit((id, _)) if id == "disputed"));
    reenable(&f);
    let current = f.attempt().into_reset_token();
    assert!(!f.results.native_enabled_at("t", &old));
    assert!(matches!(lookup(), Lookup::Miss(_)));
    assert!(save("stale-worker", &old).is_err());
    assert!(f.results.disable_native("t", &old).is_err());
    assert!(f.results.native_enabled_at("t", &current));

    save("fresh", &current).unwrap();
    assert_eq!(f.results.receipt(&key).unwrap().reset, current.0);
    assert!(
        matches!(lookup(), Lookup::Hit((id, coverage)) if id == "fresh" && coverage.checked == 2)
    );
    f.results.disable_native("t", &current).unwrap();
    assert!(!f.results.native_enabled_at("t", &current));
}

#[test]
fn native_typecheck_samples_the_generation_of_a_post_reset_pass() {
    use fastgate_observe::{InputKind, ordinary::declared_input};

    let fixture = Fixture::new();
    let root = fixture.root.path();
    let target = "native:unit";
    let key = fixture.selector("native-checker", "stable");
    let path = root.join("input");
    fs::write(&path, "unchanged").unwrap();
    let inputs = vec![
        declared_input(root, path, InputKind::NativeContent)
            .unwrap()
            .relative_to(root),
    ];
    let before = fixture.results.begin(target).unwrap().into_reset_token();
    fixture.results.disable_native(target, &before).unwrap();
    assert!(matches!(
        crate::maintenance::enable(&fixture.home, &fixture.project, &format!("target:{target}"))
            .unwrap(),
        crate::maintenance::Enable::Cleared { .. }
    ));
    let after = fixture.results.begin(target).unwrap().into_reset_token();
    assert_ne!(before, after);
    fixture
        .results
        .remember_native(
            root,
            target,
            &key,
            "fresh",
            inputs.clone(),
            NativeEvidence {
                coverage: Coverage {
                    files: 2,
                    checked: 2,
                },
                reset: after.clone(),
            },
        )
        .unwrap();
    let (attempt, lookup) = fixture
        .results
        .native_pass(root, &key)
        .lookup(target, SampleRate(10_000), &inputs)
        .into_attempt()
        .unwrap();
    assert!(
        matches!(lookup, Lookup::Sample((id, coverage)) if id == "fresh" && coverage.checked == 2),
        "the new pass could not be sampled"
    );
    let sampled = attempt.into_reset_token();
    assert_eq!(sampled, after);
    fixture.results.disable_native(target, &sampled).unwrap();
    assert!(!fixture.results.native_enabled_at(target, &after));
}
