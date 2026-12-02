use super::*;

#[test]
fn a_sample_of_a_post_reset_pass_disables_that_generation() {
    use fast_gate_observe::{InputKind, ordinary::declared_input};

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
    use fast_gate_observe::{InputKind, ordinary::declared_input};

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
        .lookup_verified(fixture.root.path(), "t", &key, SampleRate(10_000), |_| true)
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
